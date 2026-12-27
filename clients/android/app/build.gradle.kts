plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val generatedHaAssetsDir = layout.buildDirectory.dir("generated/ha-assets")
val vscreenClassesDir = layout.buildDirectory.dir("intermediates/vscreen-server-classes")
val vscreenDexOutDir = generatedHaAssetsDir.map { it.dir("bin") }
val vscreenSrcDir = layout.projectDirectory.dir("../vscreen-server/src/main/java")

val syncUiV2Assets by tasks.registering(Sync::class) {
    from(layout.projectDirectory.dir("../../../docs/ui/v2"))
    into(generatedHaAssetsDir.map { it.dir("ui/v2") })
}

val buildVScreenServerDex by tasks.registering {
    inputs.dir(vscreenSrcDir)
    outputs.file(vscreenDexOutDir.map { it.file("vscreen-server.dex") })
    doLast {
        val sdkRoot = System.getenv("ANDROID_SDK_ROOT")
            ?: System.getenv("ANDROID_HOME")
            ?: "${System.getProperty("user.home")}/Library/Android/sdk"
        val androidJarCandidates = listOf("android-36", "android-35", "android-34")
            .map { file("$sdkRoot/platforms/$it/android.jar") }
        val androidJar = androidJarCandidates.firstOrNull { it.exists() }
            ?: error("No android.jar found under $sdkRoot/platforms/")

        val buildToolsDir = file("$sdkRoot/build-tools")
        val d8Candidates = buildToolsDir.listFiles()
            ?.filter { it.isDirectory }
            ?.sortedByDescending { it.name }
            ?.map { file("${it.absolutePath}/d8") }
            ?: emptyList()
        val d8Bin = d8Candidates.firstOrNull { it.exists() && it.canExecute() }
            ?: error("No d8 binary found under $sdkRoot/build-tools/")

        val classesDir = vscreenClassesDir.get().asFile
        if (classesDir.exists()) classesDir.deleteRecursively()
        classesDir.mkdirs()

        val javaSources = vscreenSrcDir.asFileTree.matching { include("**/*.java") }.files
            .sortedBy { it.absolutePath }
        check(javaSources.isNotEmpty()) { "No Java sources found in ${vscreenSrcDir.asFile}" }

        val javaHomeJavac = System.getenv("JAVA_HOME")
            ?.takeIf { it.isNotBlank() }
            ?.let { file("$it/bin/javac") }
        val javacBin = if (javaHomeJavac != null && javaHomeJavac.exists() && javaHomeJavac.canExecute()) {
            javaHomeJavac.absolutePath
        } else {
            "javac"
        }

        val javacCmd = mutableListOf(
            javacBin,
            "-source", "17",
            "-target", "17",
            "-encoding", "UTF-8",
            "-cp", androidJar.absolutePath,
            "-d", classesDir.absolutePath,
        )
        javacCmd.addAll(javaSources.map { it.absolutePath })
        val javacProc = ProcessBuilder(javacCmd).redirectErrorStream(true).start()
        val javacOut = javacProc.inputStream.bufferedReader().use { it.readText() }
        check(javacProc.waitFor() == 0) { "javac failed for vscreen-server:\n$javacOut" }

        val classFiles = classesDir.walkTopDown()
            .filter { it.isFile && it.extension == "class" }
            .sortedBy { it.absolutePath }
            .map { it.absolutePath }
            .toList()
        check(classFiles.isNotEmpty()) { "No compiled .class files produced for vscreen-server" }

        val outDir = vscreenDexOutDir.get().asFile
        if (outDir.exists()) outDir.deleteRecursively()
        outDir.mkdirs()

        val d8Cmd = mutableListOf(
            d8Bin.absolutePath,
            "--min-api", "26",
            "--lib", androidJar.absolutePath,
            "--output", outDir.absolutePath,
        )
        d8Cmd.addAll(classFiles)
        val d8Proc = ProcessBuilder(d8Cmd).redirectErrorStream(true).start()
        val d8Out = d8Proc.inputStream.bufferedReader().use { it.readText() }
        check(d8Proc.waitFor() == 0) { "d8 failed for vscreen-server:\n$d8Out" }

        val generatedDex = file("${outDir.absolutePath}/classes.dex")
        val targetDex = file("${outDir.absolutePath}/vscreen-server.dex")
        check(generatedDex.exists()) { "d8 did not emit ${generatedDex.absolutePath}" }
        if (targetDex.exists()) targetDex.delete()
        check(generatedDex.renameTo(targetDex)) { "Failed to rename classes.dex to vscreen-server.dex" }
    }
}

android {
    namespace = "ai.humanagent.remote"
    compileSdk = 35

    sourceSets {
        getByName("main").assets.srcDir(generatedHaAssetsDir)
    }

    defaultConfig {
        applicationId = "ai.humanagent.remote"
        minSdk = 26
        targetSdk = 35
        versionCode = 33
        versionName = "0.5.1"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildFeatures {
        buildConfig = true
    }

    signingConfigs {
        getByName("debug") {
            // Mandatory v1 + v2 + v3 signing for HarmonyOS / Huawei PackageInstaller compatibility.
            enableV1Signing = true
            enableV2Signing = true
            enableV3Signing = true
        }
    }

    buildTypes {
        getByName("debug") {
            signingConfig = signingConfigs.getByName("debug")
        }
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
    }

    androidResources {
        noCompress += listOf("tgz", "gz")
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

tasks.named("preBuild") {
    dependsOn(syncUiV2Assets, buildVScreenServerDex)
}

dependencies {
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test:core-ktx:1.6.1")
}
