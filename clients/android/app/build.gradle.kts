plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val generatedHaAssetsDir = layout.buildDirectory.dir("generated/ha-assets")
val syncUiV2Assets by tasks.registering(Sync::class) {
    from(layout.projectDirectory.dir("../../../docs/ui/v2"))
    into(generatedHaAssetsDir.map { it.dir("ui/v2") })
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
        versionCode = 12
        versionName = "0.2.9"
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

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

tasks.named("preBuild") {
    dependsOn(syncUiV2Assets)
}

dependencies {
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
