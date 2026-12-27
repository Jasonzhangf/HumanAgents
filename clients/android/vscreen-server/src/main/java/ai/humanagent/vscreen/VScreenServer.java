package ai.humanagent.vscreen;

import android.app.UiAutomation;
import android.content.ClipData;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Rect;
import android.os.Bundle;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Looper;
import android.os.Process;
import android.util.Base64;
import android.util.SparseArray;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Clean-room MIT VirtualDisplay loopback HTTP server executed via:
 *   CLASSPATH=<dex> app_process /system/bin ai.humanagent.vscreen.VScreenServer --port 10087 --token-file <path>
 */
public final class VScreenServer {
    private static final int FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES = 1;
    private static final int MAX_TREE_NODES = 400;

    private final int port;
    private final String token;
    private final VirtualDisplayHost displayHost;
    private final ExecutorService executor = Executors.newCachedThreadPool();
    private final Object uiAutoLock = new Object();
    private volatile boolean running = true;
    private volatile boolean userTakeoverActive = false;
    private ServerSocket serverSocket;
    private HandlerThread uiAutoThread;
    private UiAutomation uiAutomation;

    public VScreenServer(int port, String token) {
        this.port = port;
        this.token = token;
        this.displayHost = new VirtualDisplayHost();
    }

    public static void main(String[] args) {
        int port = VScreenProtocol.DEFAULT_PORT;
        String token = "";
        String tokenFile = "";
        boolean tokenStdin = false;

        for (int i = 0; i < args.length; i++) {
            String arg = args[i];
            if ("--port".equals(arg) && i + 1 < args.length) {
                try {
                    port = Integer.parseInt(args[++i]);
                } catch (NumberFormatException ignored) {}
            } else if ("--token".equals(arg) && i + 1 < args.length) {
                token = args[++i].trim();
            } else if ("--token-file".equals(arg) && i + 1 < args.length) {
                tokenFile = args[++i].trim();
            } else if ("--token-stdin".equals(arg)) {
                tokenStdin = true;
            }
        }

        if (token.isEmpty() && tokenStdin) {
            token = readFirstLineUtf8(System.in).trim();
        }
        if (token.isEmpty() && !tokenFile.isEmpty()) {
            token = readFileUtf8(tokenFile).trim();
        }
        if (token.isEmpty()) {
            System.err.println("[vscreen] ERROR: missing --token, --token-file, or --token-stdin (fail-closed)");
            System.exit(2);
            return;
        }

        VScreenServer server = new VScreenServer(port, token);
        Runtime.getRuntime().addShutdownHook(new Thread(server::shutdown, "ha-vscreen-shutdown"));
        try {
            server.runLoop();
        } catch (Throwable t) {
            System.err.println("[vscreen] FATAL: " + t);
            t.printStackTrace(System.err);
            System.exit(1);
        }
    }

    private void runLoop() throws IOException {
        displayHost.ensureContext();
        InetAddress loopback = InetAddress.getByName("127.0.0.1");
        serverSocket = new ServerSocket(port, 16, loopback);
        serverSocket.setReuseAddress(true);
        int uid = Process.myUid();
        System.out.println(
            "[vscreen] READY pid=" + Process.myPid()
                + " uid=" + uid
                + " mode=" + VScreenProtocol.resolveMode(uid)
                + " bind=127.0.0.1:" + port
        );
        System.out.flush();

        while (running) {
            try {
                Socket client = serverSocket.accept();
                client.setSoTimeout(15_000);
                executor.submit(() -> handleClient(client));
            } catch (IOException e) {
                if (running) {
                    System.err.println("[vscreen] accept error: " + e.getMessage());
                }
            }
        }
    }

    private void shutdown() {
        running = false;
        if (serverSocket != null) {
            try { serverSocket.close(); } catch (IOException ignored) {}
        }
        disconnectUiAutomation();
        displayHost.destroyAll();
        executor.shutdownNow();
    }

    private UiAutomation ensureUiAutomation() {
        synchronized (uiAutoLock) {
            if (uiAutomation != null) {
                return uiAutomation;
            }
            try {
                if (uiAutoThread == null) {
                    uiAutoThread = new HandlerThread("ha-vscreen-uiauto");
                    uiAutoThread.start();
                }
                Looper looper = uiAutoThread.getLooper();
                Class<?> connClass = Class.forName("android.app.UiAutomationConnection");
                Constructor<?> connCtor = connClass.getDeclaredConstructor();
                connCtor.setAccessible(true);
                Object conn = connCtor.newInstance();

                Class<?> ifaceClass = Class.forName("android.app.IUiAutomationConnection");
                Constructor<UiAutomation> ctor = UiAutomation.class.getDeclaredConstructor(Looper.class, ifaceClass);
                ctor.setAccessible(true);
                UiAutomation auto = ctor.newInstance(looper, conn);

                boolean connected = false;
                try {
                    Method connectWithFlags = UiAutomation.class.getMethod("connect", int.class);
                    connectWithFlags.invoke(auto, FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
                    connected = true;
                } catch (NoSuchMethodException ignored) {
                    Method connectNoArg = UiAutomation.class.getMethod("connect");
                    connectNoArg.invoke(auto);
                    connected = true;
                }
                if (connected) {
                    uiAutomation = auto;
                }
            } catch (Throwable t) {
                System.err.println("[vscreen] ensureUiAutomation unavailable: " + t.getMessage());
            }
            return uiAutomation;
        }
    }

    private void disconnectUiAutomation() {
        synchronized (uiAutoLock) {
            if (uiAutomation != null) {
                try {
                    Method disconnect = UiAutomation.class.getMethod("disconnect");
                    disconnect.invoke(uiAutomation);
                } catch (Throwable ignored) {}
                uiAutomation = null;
            }
            if (uiAutoThread != null) {
                try { uiAutoThread.quitSafely(); } catch (Throwable ignored) {}
                uiAutoThread = null;
            }
        }
    }

    private void handleClient(Socket socket) {
        try (Socket s = socket) {
            BufferedInputStream in = new BufferedInputStream(s.getInputStream());
            OutputStream out = s.getOutputStream();

            String requestLine = readAsciiLine(in);
            if (requestLine == null || requestLine.isEmpty()) {
                return;
            }
            String[] parts = requestLine.split("\\s+");
            if (parts.length < 2) {
                sendJson(out, 400, errorJson("bad_request_line"));
                return;
            }
            String method = parts[0].toUpperCase(Locale.US);
            String fullPath = parts[1];
            int qIdx = fullPath.indexOf('?');
            String path = qIdx >= 0 ? fullPath.substring(0, qIdx) : fullPath;

            Map<String, String> headers = new HashMap<>();
            int contentLength = 0;
            String line;
            while ((line = readAsciiLine(in)) != null && !line.isEmpty()) {
                int colon = line.indexOf(':');
                if (colon > 0) {
                    String k = line.substring(0, colon).trim().toLowerCase(Locale.US);
                    String v = line.substring(colon + 1).trim();
                    headers.put(k, v);
                    if ("content-length".equals(k)) {
                        try {
                            contentLength = Integer.parseInt(v);
                        } catch (NumberFormatException ignored) {
                            contentLength = -1;
                        }
                    }
                }
            }

            if (contentLength < 0 || contentLength > VScreenProtocol.MAX_BODY_BYTES) {
                sendJson(out, 413, errorJson("payload_too_large"));
                return;
            }

            String body = "";
            if (contentLength > 0) {
                byte[] buf = new byte[contentLength];
                int read = 0;
                while (read < contentLength) {
                    int n = in.read(buf, read, contentLength - read);
                    if (n < 0) break;
                    read += n;
                }
                body = new String(buf, 0, read, StandardCharsets.UTF_8);
            }

            // Health is unauthenticated for local readiness probes.
            if ("GET".equals(method) && "/vscreen/health".equals(path)) {
                sendJson(out, 200, handleHealth());
                return;
            }

            // Fail-closed token check for every other endpoint.
            if (!VScreenProtocol.validateToken(
                token,
                headers.get(VScreenProtocol.TOKEN_HEADER),
                headers.get(VScreenProtocol.AUTH_HEADER)
            )) {
                sendJson(out, 401, errorJson("unauthorized"));
                return;
            }

            if (!"POST".equals(method)) {
                sendJson(out, 405, errorJson("method_not_allowed"));
                return;
            }

            JSONObject req;
            try {
                req = body.trim().isEmpty() ? new JSONObject() : new JSONObject(body);
            } catch (Exception e) {
                sendJson(out, 400, errorJson("invalid_json"));
                return;
            }

            switch (path) {
                case "/vscreen/create":
                    sendJson(out, 200, handleCreate(req));
                    break;
                case "/vscreen/destroy":
                    sendJson(out, 200, handleDestroy(req));
                    break;
                case "/vscreen/launch_app":
                    sendJson(out, 200, handleLaunchApp(req));
                    break;
                case "/vscreen/observe":
                    sendJson(out, 200, handleObserve(req));
                    break;
                case "/vscreen/act":
                    sendJson(out, 200, handleAct(req));
                    break;
                case "/vscreen/takeover":
                    sendJson(out, 200, handleTakeover(req));
                    break;
                case "/vscreen/shutdown":
                    JSONObject bye = new JSONObject();
                    putSafe(bye, "ok", true);
                    putSafe(bye, "shuttingDown", true);
                    sendJson(out, 200, bye);
                    Thread exitThread = new Thread(() -> {
                        sleepQuietly(80L);
                        shutdown();
                        System.exit(0);
                    }, "ha-vscreen-exit");
                    exitThread.setDaemon(true);
                    exitThread.start();
                    break;
                default:
                    sendJson(out, 404, errorJson("not_found"));
                    break;
            }
        } catch (Throwable t) {
            System.err.println("[vscreen] request error: " + t.getMessage());
        }
    }

    private JSONObject handleTakeover(JSONObject req) {
        if (req.has("active") && !req.isNull("active")) {
            userTakeoverActive = req.optBoolean("active", false);
        }
        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "userTakeoverActive", userTakeoverActive);
        return resp;
    }

    private JSONObject handleHealth() {
        int uid = Process.myUid();
        Map<Integer, VScreenProtocol.DisplayForeground> active = queryDisplayForegrounds();
        VScreenProtocol.DisplayForeground d0 = active.get(0);
        String d0Pkg = d0 != null ? d0.packageName : "";
        String d0Act = d0 != null ? d0.activity : "";

        JSONArray arr = new JSONArray();
        List<VirtualDisplayHost.DisplayEntry> entries = displayHost.listDisplays();
        for (VirtualDisplayHost.DisplayEntry entry : entries) {
            VScreenProtocol.DisplayForeground fg = active.get(entry.displayId);
            String pkg = fg != null ? fg.packageName : entry.lastPackageName;
            String act = fg != null ? fg.activity : entry.lastActivity;
            entry.lastPackageName = pkg;
            entry.lastActivity = act;
            JSONObject obj = new JSONObject();
            putSafe(obj, "displayId", entry.displayId);
            putSafe(obj, "width", entry.width);
            putSafe(obj, "height", entry.height);
            putSafe(obj, "dpi", entry.dpi);
            putSafe(obj, "name", entry.name);
            putSafe(obj, "packageName", pkg);
            putSafe(obj, "activity", act);
            arr.put(obj);
        }

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "pid", Process.myPid());
        putSafe(resp, "uid", uid);
        putSafe(resp, "mode", VScreenProtocol.resolveMode(uid));
        putSafe(resp, "displays", arr);
        putSafe(resp, "display0Package", d0Pkg);
        putSafe(resp, "display0Activity", d0Act);
        putSafe(resp, "foregroundPackage", d0Pkg);
        putSafe(resp, "foregroundActivity", d0Act);
        putSafe(resp, "userTakeoverActive", userTakeoverActive);
        return resp;
    }

    private JSONObject handleCreate(JSONObject req) {
        int width = req.optInt("width", VirtualDisplayHost.DEFAULT_WIDTH);
        int height = req.optInt("height", VirtualDisplayHost.DEFAULT_HEIGHT);
        int dpi = req.optInt("dpi", VirtualDisplayHost.DEFAULT_DPI);
        String name = optCleanString(req, "name", "");
        try {
            VirtualDisplayHost.DisplayEntry entry = displayHost.createDisplay(width, height, dpi, name);
            JSONObject resp = new JSONObject();
            putSafe(resp, "ok", true);
            putSafe(resp, "displayId", entry.displayId);
            putSafe(resp, "width", entry.width);
            putSafe(resp, "height", entry.height);
            putSafe(resp, "dpi", entry.dpi);
            putSafe(resp, "name", entry.name);
            putSafe(resp, "surfaceReady", entry.imageReader.getSurface().isValid());
            return resp;
        } catch (Throwable t) {
            return errorJson(t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName());
        }
    }

    private JSONObject handleDestroy(JSONObject req) {
        int displayId = req.optInt("displayId", -1);
        if (displayId <= 0) {
            return errorJson("invalid_display_id");
        }
        boolean destroyed = displayHost.destroyDisplay(displayId);
        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", destroyed);
        putSafe(resp, "displayId", displayId);
        if (!destroyed) {
            putSafe(resp, "error", "display_not_found");
        }
        return resp;
    }

    private JSONObject handleLaunchApp(JSONObject req) {
        int displayId = req.optInt("displayId", -1);
        String pkg = optCleanString(req, "packageName", "").trim();
        String activity = optCleanString(req, "activity", "").trim();

        if (displayId < 0) {
            return errorJson("invalid_display_id");
        }
        VirtualDisplayHost.DisplayEntry entry = displayId > 0 ? displayHost.getDisplay(displayId) : null;
        if (displayId > 0 && entry == null) {
            return errorJson("display_not_found");
        }
        if (!VScreenProtocol.isValidPackageName(pkg)) {
            return errorJson("invalid_package_name");
        }

        // Display 0 conflict guard applies only to VirtualDisplays (> 0).
        Map<Integer, VScreenProtocol.DisplayForeground> fgs = queryDisplayForegrounds();
        VScreenProtocol.DisplayForeground d0 = fgs.get(0);
        String d0Pkg = d0 != null ? d0.packageName : "";
        String d0Act = d0 != null ? d0.activity : "";
        if (displayId > 0 && VScreenProtocol.isDisplay0Conflict(pkg, d0Pkg)) {
            return conflictJson(displayId, pkg, d0Pkg, d0Act);
        }

        String component = "";
        if (!activity.isEmpty()) {
            String candidate = activity.contains("/") ? activity : (pkg + "/" + activity);
            if (!VScreenProtocol.isValidComponent(candidate)) {
                return errorJson("invalid_activity_component");
            }
            component = candidate;
        } else {
            component = resolveLaunchComponent(pkg);
        }

        if (component.isEmpty()) {
            return errorJson("launch_component_not_found");
        }

        String[] cmd = displayId == 0
            ? new String[] { "am", "start", "-f", "0x10000000", "-n", component }
            : new String[] { "am", "start", "--display", String.valueOf(displayId), "-n", component };
        CommandResult amRes = execCommand(cmd, 10_000L);
        if (amRes.exitCode != 0) {
            JSONObject err = errorJson("am_start_failed");
            putSafe(err, "exitCode", amRes.exitCode);
            putSafe(err, "detail", (amRes.stdout + " " + amRes.stderr).trim());
            return err;
        }

        sleepQuietly(700L);
        Map<Integer, VScreenProtocol.DisplayForeground> after = queryDisplayForegrounds();
        VScreenProtocol.DisplayForeground targetFg = after.get(displayId);
        VScreenProtocol.DisplayForeground afterD0 = after.get(0);
        String activePkg = targetFg != null ? targetFg.packageName : pkg;
        String activeAct = targetFg != null ? targetFg.activity : "";
        if (entry != null) {
            entry.lastPackageName = activePkg;
            entry.lastActivity = activeAct;
        }

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "packageName", activePkg);
        putSafe(resp, "activity", activeAct);
        putSafe(resp, "component", component);
        putSafe(resp, "display0Package", afterD0 != null ? afterD0.packageName : d0Pkg);
        putSafe(resp, "display0Activity", afterD0 != null ? afterD0.activity : d0Act);
        putSafe(resp, "foregroundPackage", activePkg);
        putSafe(resp, "foregroundActivity", activeAct);
        putSafe(resp, "conflictPaused", false);
        return resp;
    }

    private JSONObject handleObserve(JSONObject req) {
        int displayId = req.optInt("displayId", -1);
        boolean includeTree = req.optBoolean("includeTree", true);
        boolean includeScreenshot = req.optBoolean("includeScreenshot", true);
        int maxWidth = req.optInt("maxWidth", 720);
        int quality = req.optInt("quality", 75);

        if (displayId < 0) {
            return errorJson("invalid_display_id");
        }
        VirtualDisplayHost.DisplayEntry entry = displayId > 0 ? displayHost.getDisplay(displayId) : null;
        if (displayId > 0 && entry == null) {
            return errorJson("display_not_found");
        }

        Map<Integer, VScreenProtocol.DisplayForeground> fgs = queryDisplayForegrounds();
        VScreenProtocol.DisplayForeground d0 = fgs.get(0);
        VScreenProtocol.DisplayForeground target = fgs.get(displayId);
        String d0Pkg = d0 != null ? d0.packageName : "";
        String d0Act = d0 != null ? d0.activity : "";
        String pkg = target != null ? target.packageName : (entry != null ? entry.lastPackageName : "");
        String act = target != null ? target.activity : (entry != null ? entry.lastActivity : "");
        if (entry != null) {
            entry.lastPackageName = pkg;
            entry.lastActivity = act;
        }

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "packageName", pkg);
        putSafe(resp, "activity", act);
        putSafe(resp, "display0Package", d0Pkg);
        putSafe(resp, "display0Activity", d0Act);
        putSafe(resp, "foregroundPackage", pkg);
        putSafe(resp, "foregroundActivity", act);
        putSafe(resp, "userTakeoverActive", userTakeoverActive);
        if (entry != null) {
            putSafe(resp, "width", entry.width);
            putSafe(resp, "height", entry.height);
        }

        if (includeScreenshot) {
            if (displayId == 0) {
                ScreenshotResult shot = captureDisplay0JpegBase64(maxWidth, quality);
                if (shot != null) {
                    putSafe(resp, "screenshotJpegBase64", shot.base64);
                    putSafe(resp, "width", shot.width);
                    putSafe(resp, "height", shot.height);
                }
            } else {
                String b64 = displayHost.captureJpegBase64(displayId, maxWidth, quality);
                if (b64 != null) {
                    putSafe(resp, "screenshotJpegBase64", b64);
                }
            }
        }

        if (includeTree) {
            if (displayId == 0) {
                TreeResult autoTree = dumpTreeViaUiAutomation(0);
                if (autoTree.available && autoTree.nodes.length() > 0) {
                    putSafe(resp, "nodes", autoTree.nodes);
                    putSafe(resp, "uiTree", autoTree.xml);
                    putSafe(resp, "uiTreeSource", "uiautomation");
                } else {
                    String xml = dumpDisplay0ViaUiAutomator();
                    putSafe(resp, "nodes", new JSONArray());
                    putSafe(resp, "uiTree", xml);
                    putSafe(resp, "uiTreeSource", "uiautomator");
                }
            } else {
                // Strictly never fall back to Display 0 uiautomator dump for VirtualDisplay > 0.
                TreeResult vdTree = dumpTreeViaUiAutomation(displayId);
                putSafe(resp, "nodes", vdTree.nodes);
                putSafe(resp, "uiTree", vdTree.xml);
                putSafe(resp, "uiTreeSource", vdTree.available ? "uiautomation" : "unavailable");
                if (!vdTree.error.isEmpty()) {
                    putSafe(resp, "uiTreeError", vdTree.error);
                }
            }
        }

        return resp;
    }

    private JSONObject handleAct(JSONObject req) {
        int displayId = req.optInt("displayId", -1);
        String action = optCleanString(req, "action", "").trim().toLowerCase(Locale.US);
        JSONObject args = req.optJSONObject("args");
        if (args == null) args = new JSONObject();
        String reqPkg = optCleanString(req, "packageName", "").trim();

        if (displayId < 0) {
            return errorJson("invalid_display_id");
        }
        VirtualDisplayHost.DisplayEntry entry = displayId > 0 ? displayHost.getDisplay(displayId) : null;
        if (displayId > 0 && entry == null) {
            return errorJson("display_not_found");
        }

        Map<Integer, VScreenProtocol.DisplayForeground> fgs = queryDisplayForegrounds();
        VScreenProtocol.DisplayForeground d0 = fgs.get(0);
        VScreenProtocol.DisplayForeground target = fgs.get(displayId);
        String d0Pkg = d0 != null ? d0.packageName : "";
        String d0Act = d0 != null ? d0.activity : "";
        String activePkg = !reqPkg.isEmpty()
            ? reqPkg
            : (target != null ? target.packageName : (entry != null ? entry.lastPackageName : ""));
        String activeAct = target != null ? target.activity : (entry != null ? entry.lastActivity : "");

        // Display 0 conflict guard applies only when acting on a VirtualDisplay (> 0).
        if (displayId > 0 && VScreenProtocol.isDisplay0Conflict(activePkg, d0Pkg)) {
            return conflictJson(displayId, activePkg, d0Pkg, d0Act);
        }

        CommandResult res;
        switch (action) {
            case "tap": {
                int x = args.optInt("x", -1);
                int y = args.optInt("y", -1);
                if (x < 0 || y < 0) return errorJson("invalid_tap_coordinates");
                res = execCommand(inputCmd(displayId, "tap", String.valueOf(x), String.valueOf(y)), 5_000L);
                break;
            }
            case "swipe": {
                int x = args.optInt("x", -1);
                int y = args.optInt("y", -1);
                int x2 = args.optInt("x2", -1);
                int y2 = args.optInt("y2", -1);
                int durationMs = Math.min(Math.max(args.optInt("durationMs", 300), 50), 5000);
                if (x < 0 || y < 0 || x2 < 0 || y2 < 0) return errorJson("invalid_swipe_coordinates");
                res = execCommand(
                    inputCmd(
                        displayId,
                        "swipe",
                        String.valueOf(x), String.valueOf(y),
                        String.valueOf(x2), String.valueOf(y2),
                        String.valueOf(durationMs)
                    ),
                    8_000L
                );
                break;
            }
            case "keyevent": {
                String keycode = optCleanString(args, "keycode", "").trim();
                if (!VScreenProtocol.isValidKeycode(keycode)) return errorJson("invalid_keycode");
                res = execCommand(inputCmd(displayId, "keyevent", keycode), 5_000L);
                break;
            }
            case "text": {
                String text = optCleanString(args, "text", "");
                if (text.isEmpty()) return errorJson("empty_text");
                if (VScreenProtocol.needsClipboardInput(text)) {
                    res = injectUnicodeText(displayId, text);
                } else {
                    String encoded = VScreenProtocol.encodeInputTextAscii(text);
                    res = execCommand(inputCmd(displayId, "text", encoded), 5_000L);
                }
                break;
            }
            default:
                return errorJson("unsupported_action");
        }

        if (res.exitCode != 0) {
            JSONObject err = errorJson("input_inject_failed");
            putSafe(err, "exitCode", res.exitCode);
            putSafe(err, "detail", (res.stdout + " " + res.stderr).trim());
            return err;
        }

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "action", action);
        putSafe(resp, "display0Package", d0Pkg);
        putSafe(resp, "display0Activity", d0Act);
        putSafe(resp, "foregroundPackage", activePkg);
        putSafe(resp, "foregroundActivity", activeAct);
        putSafe(resp, "packageName", activePkg);
        putSafe(resp, "activity", activeAct);
        putSafe(resp, "conflictPaused", false);
        return resp;
    }

    private static String[] inputCmd(int displayId, String... tail) {
        if (displayId == 0) {
            String[] cmd = new String[1 + tail.length];
            cmd[0] = "input";
            System.arraycopy(tail, 0, cmd, 1, tail.length);
            return cmd;
        }
        String[] cmd = new String[3 + tail.length];
        cmd[0] = "input";
        cmd[1] = "-d";
        cmd[2] = String.valueOf(displayId);
        System.arraycopy(tail, 0, cmd, 3, tail.length);
        return cmd;
    }

    private CommandResult injectUnicodeText(int displayId, String text) {
        // 1. Prefer direct ACTION_SET_TEXT on focused editable node belonging strictly to displayId.
        if (trySetTextViaUiAutomation(displayId, text)) {
            return new CommandResult(0, "uiautomation_set_text", "");
        }

        // 2. Binder IClipboard.setPrimaryClip + KEYCODE_PASTE (279), works on Android 12-16 for CJK/Unicode.
        if (trySetClipboardViaBinder(text)) {
            return execCommand(inputCmd(displayId, "keyevent", "279"), 5_000L);
        }

        // 3. Last-resort shell clipboard command + KEYCODE_PASTE (279).
        CommandResult setClip = execCommand(new String[] { "cmd", "clipboard", "set-text", text }, 4_000L);
        if (setClip.exitCode != 0) {
            return setClip;
        }
        return execCommand(inputCmd(displayId, "keyevent", "279"), 5_000L);
    }

    private boolean trySetTextViaUiAutomation(int displayId, String text) {
        UiAutomation auto = ensureUiAutomation();
        if (auto == null) return false;
        try {
            List<AccessibilityWindowInfo> windows = getWindowsForDisplay(auto, displayId);
            for (AccessibilityWindowInfo w : windows) {
                AccessibilityNodeInfo root = w.getRoot();
                if (root == null) continue;
                AccessibilityNodeInfo focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
                if (focused != null && focused.isEditable() && !focused.isPassword()) {
                    Bundle args = new Bundle();
                    args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text);
                    if (focused.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)) {
                        return true;
                    }
                }
            }
        } catch (Throwable t) {
            System.err.println("[vscreen] trySetTextViaUiAutomation error: " + t.getMessage());
        }
        return false;
    }

    private boolean trySetClipboardViaBinder(String text) {
        try {
            Class<?> smClass = Class.forName("android.os.ServiceManager");
            IBinder binder = (IBinder) smClass.getMethod("getService", String.class).invoke(null, "clipboard");
            if (binder == null) return false;
            Class<?> stubClass = Class.forName("android.content.IClipboard$Stub");
            Object clipboard = stubClass.getMethod("asInterface", IBinder.class).invoke(null, binder);
            if (clipboard == null) return false;

            ClipData clip = ClipData.newPlainText("humanagent", text);
            String callingPkg = Process.myUid() == 2000 ? "com.android.shell" : "android";
            int userId = 0;

            for (Method m : clipboard.getClass().getMethods()) {
                if (!"setPrimaryClip".equals(m.getName())) continue;
                Class<?>[] p = m.getParameterTypes();
                try {
                    if (p.length == 2 && p[0] == ClipData.class && p[1] == String.class) {
                        m.invoke(clipboard, clip, callingPkg);
                        return true;
                    } else if (p.length == 3 && p[0] == ClipData.class && p[1] == String.class && p[2] == int.class) {
                        m.invoke(clipboard, clip, callingPkg, userId);
                        return true;
                    } else if (p.length == 4 && p[0] == ClipData.class && p[1] == String.class && p[2] == String.class && p[3] == int.class) {
                        m.invoke(clipboard, clip, callingPkg, null, userId);
                        return true;
                    } else if (p.length == 5 && p[0] == ClipData.class && p[1] == String.class && p[2] == String.class && p[3] == int.class && p[4] == int.class) {
                        m.invoke(clipboard, clip, callingPkg, null, userId, 0);
                        return true;
                    }
                } catch (Throwable inner) {
                    System.err.println("[vscreen] setPrimaryClip overload(" + p.length + ") failed: " + inner.getMessage());
                }
            }
        } catch (Throwable t) {
            System.err.println("[vscreen] trySetClipboardViaBinder error: " + t.getMessage());
        }
        return false;
    }

    private List<AccessibilityWindowInfo> getWindowsForDisplay(UiAutomation auto, int displayId) {
        List<AccessibilityWindowInfo> out = new ArrayList<>();
        try {
            Method getAll = UiAutomation.class.getMethod("getWindowsOnAllDisplays");
            @SuppressWarnings("unchecked")
            SparseArray<List<AccessibilityWindowInfo>> sparse =
                (SparseArray<List<AccessibilityWindowInfo>>) getAll.invoke(auto);
            if (sparse != null) {
                List<AccessibilityWindowInfo> list = sparse.get(displayId);
                if (list != null) {
                    out.addAll(list);
                }
                return out;
            }
        } catch (Throwable ignored) {}

        try {
            List<AccessibilityWindowInfo> windows = auto.getWindows();
            if (windows != null) {
                for (AccessibilityWindowInfo w : windows) {
                    if (w != null && w.getDisplayId() == displayId) {
                        out.add(w);
                    }
                }
            }
        } catch (Throwable ignored) {}
        return out;
    }

    private static final class TreeResult {
        final boolean available;
        final JSONArray nodes;
        final String xml;
        final String error;

        TreeResult(boolean available, JSONArray nodes, String xml, String error) {
            this.available = available;
            this.nodes = nodes;
            this.xml = xml;
            this.error = error;
        }
    }

    private TreeResult dumpTreeViaUiAutomation(int displayId) {
        UiAutomation auto = ensureUiAutomation();
        if (auto == null) {
            return new TreeResult(false, new JSONArray(), "", "uiautomation_unavailable");
        }
        try {
            List<AccessibilityWindowInfo> windows = getWindowsForDisplay(auto, displayId);
            JSONArray nodes = new JSONArray();
            StringBuilder xml = new StringBuilder(2048);
            xml.append("<hierarchy displayId=\"").append(displayId).append("\">");
            AtomicInteger refSeq = new AtomicInteger(0);
            AtomicInteger nodeCount = new AtomicInteger(0);

            for (AccessibilityWindowInfo w : windows) {
                if (w == null || w.getDisplayId() != displayId) continue;
                AccessibilityNodeInfo root = w.getRoot();
                if (root == null) continue;
                traverseNode(root, refSeq, nodeCount, nodes, xml);
            }
            xml.append("</hierarchy>");
            return new TreeResult(true, nodes, xml.toString(), "");
        } catch (Throwable t) {
            return new TreeResult(false, new JSONArray(), "", t.getMessage() != null ? t.getMessage() : t.toString());
        }
    }

    private static void traverseNode(
        AccessibilityNodeInfo node,
        AtomicInteger refSeq,
        AtomicInteger nodeCount,
        JSONArray nodes,
        StringBuilder xml
    ) {
        if (node == null || nodeCount.get() >= MAX_TREE_NODES) return;
        nodeCount.incrementAndGet();

        String pkg = node.getPackageName() != null ? node.getPackageName().toString() : "";
        String cls = node.getClassName() != null ? node.getClassName().toString() : "";
        String viewId = node.getViewIdResourceName() != null ? node.getViewIdResourceName() : "";
        boolean isPassword = node.isPassword();
        String text = isPassword ? "" : (node.getText() != null ? node.getText().toString() : "");
        String desc = node.getContentDescription() != null ? node.getContentDescription().toString() : "";
        Rect rect = new Rect();
        node.getBoundsInScreen(rect);

        boolean interesting = node.isClickable() || node.isEditable() || node.isScrollable()
            || isPassword || !text.isEmpty() || !desc.isEmpty() || !viewId.isEmpty();
        if (interesting) {
            String ref = "@n" + refSeq.incrementAndGet();
            JSONObject obj = new JSONObject();
            putSafe(obj, "ref", ref);
            putSafe(obj, "pkg", pkg);
            putSafe(obj, "packageName", pkg);
            putSafe(obj, "className", cls);
            putSafe(obj, "viewId", viewId);
            putSafe(obj, "text", text);
            putSafe(obj, "contentDesc", desc);
            putSafe(obj, "desc", desc);
            putSafe(obj, "isPassword", isPassword);
            putSafe(obj, "clickable", node.isClickable());
            putSafe(obj, "editable", node.isEditable());
            putSafe(obj, "scrollable", node.isScrollable());
            putSafe(obj, "focused", node.isFocused());
            putSafe(obj, "enabled", node.isEnabled());
            JSONObject bounds = new JSONObject();
            putSafe(bounds, "left", rect.left);
            putSafe(bounds, "top", rect.top);
            putSafe(bounds, "right", rect.right);
            putSafe(bounds, "bottom", rect.bottom);
            putSafe(bounds, "cx", rect.centerX());
            putSafe(bounds, "cy", rect.centerY());
            putSafe(obj, "bounds", bounds);
            nodes.put(obj);
        }

        xml.append("<node pkg=\"").append(escapeXml(pkg))
            .append("\" class=\"").append(escapeXml(cls))
            .append("\" resource-id=\"").append(escapeXml(viewId))
            .append("\" text=\"").append(escapeXml(text))
            .append("\" content-desc=\"").append(escapeXml(desc))
            .append("\" password=\"").append(isPassword)
            .append("\" clickable=\"").append(node.isClickable())
            .append("\" editable=\"").append(node.isEditable())
            .append("\" enabled=\"").append(node.isEnabled())
            .append("\" bounds=\"[").append(rect.left).append(',').append(rect.top)
            .append("][").append(rect.right).append(',').append(rect.bottom).append("]\">");

        int children = node.getChildCount();
        for (int i = 0; i < children; i++) {
            if (nodeCount.get() >= MAX_TREE_NODES) break;
            traverseNode(node.getChild(i), refSeq, nodeCount, nodes, xml);
        }
        xml.append("</node>");
    }

    private static final class ScreenshotResult {
        final String base64;
        final int width;
        final int height;

        ScreenshotResult(String base64, int width, int height) {
            this.base64 = base64;
            this.width = width;
            this.height = height;
        }
    }

    private ScreenshotResult captureDisplay0JpegBase64(int maxWidth, int quality) {
        try {
            java.lang.Process proc = new ProcessBuilder("screencap", "-p").start();
            ByteArrayOutputStream pngBuf = new ByteArrayOutputStream(256 * 1024);
            Thread tOut = new Thread(() -> copyQuietly(proc.getInputStream(), pngBuf));
            tOut.start();
            boolean finished = proc.waitFor(8_000L, TimeUnit.MILLISECONDS);
            if (!finished) {
                proc.destroyForcibly();
                return null;
            }
            tOut.join(1000L);
            if (proc.exitValue() != 0 || pngBuf.size() == 0) {
                return null;
            }
            byte[] pngBytes = pngBuf.toByteArray();
            Bitmap bmp = BitmapFactory.decodeByteArray(pngBytes, 0, pngBytes.length);
            if (bmp == null) return null;
            Bitmap scaled = null;
            try {
                int clampedMax = maxWidth > 0 ? Math.min(Math.max(maxWidth, 160), 1440) : 720;
                Bitmap outBmp = bmp;
                if (bmp.getWidth() > clampedMax) {
                    int targetH = Math.max(1, (int) ((long) bmp.getHeight() * clampedMax / bmp.getWidth()));
                    scaled = Bitmap.createScaledBitmap(bmp, clampedMax, targetH, true);
                    outBmp = scaled;
                }
                int clampedQuality = quality > 0 ? Math.min(Math.max(quality, 20), 95) : 75;
                ByteArrayOutputStream baos = new ByteArrayOutputStream();
                outBmp.compress(Bitmap.CompressFormat.JPEG, clampedQuality, baos);
                return new ScreenshotResult(
                    Base64.encodeToString(baos.toByteArray(), Base64.NO_WRAP),
                    outBmp.getWidth(),
                    outBmp.getHeight()
                );
            } finally {
                if (scaled != null && scaled != bmp) scaled.recycle();
                bmp.recycle();
            }
        } catch (Throwable t) {
            System.err.println("[vscreen] captureDisplay0JpegBase64 error: " + t.getMessage());
            return null;
        }
    }

    private String resolveLaunchComponent(String pkg) {
        CommandResult res = execCommand(
            new String[] { "cmd", "package", "resolve-activity", "--brief", pkg },
            5_000L
        );
        if (res.exitCode == 0 && res.stdout != null) {
            String[] lines = res.stdout.split("\\r?\\n");
            for (int i = lines.length - 1; i >= 0; i--) {
                String line = lines[i].trim();
                if (VScreenProtocol.isValidComponent(line)) {
                    return line;
                }
            }
        }
        return "";
    }

    private Map<Integer, VScreenProtocol.DisplayForeground> queryDisplayForegrounds() {
        CommandResult act = execCommand(new String[] { "dumpsys", "activity", "activities" }, 5_000L);
        Map<Integer, VScreenProtocol.DisplayForeground> map = VScreenProtocol.parseDisplayForegrounds(act.stdout);
        if (!map.containsKey(0)) {
            CommandResult win = execCommand(new String[] { "dumpsys", "window", "displays" }, 5_000L);
            VScreenProtocol.DisplayForeground d0 = VScreenProtocol.parseWindowDisplayFocus(win.stdout, 0);
            if (d0 != null) map.put(0, d0);
        }
        return map;
    }

    private String dumpDisplay0ViaUiAutomator() {
        String dumpPath = "/data/local/tmp/ha_vscreen_dump_0.xml";
        CommandResult res = execCommand(
            new String[] { "uiautomator", "dump", "--compressed", dumpPath },
            8_000L
        );
        if (res.exitCode != 0) {
            return "";
        }
        String xml = readFileUtf8(dumpPath);
        try { new File(dumpPath).delete(); } catch (Throwable ignored) {}
        return xml;
    }

    private static String optCleanString(JSONObject obj, String key, String defaultVal) {
        if (obj == null || !obj.has(key) || obj.isNull(key)) {
            return defaultVal;
        }
        return obj.optString(key, defaultVal);
    }

    private static String escapeXml(String s) {
        if (s == null) return "";
        return s.replace("&", "&amp;")
            .replace("<", "&lt;")
            .replace(">", "&gt;")
            .replace("\"", "&quot;");
    }

    private static JSONObject conflictJson(int displayId, String pkg, String d0Pkg, String d0Act) {
        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", false);
        putSafe(resp, "conflictPaused", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "foregroundDisplay0", d0Pkg);
        putSafe(resp, "display0Package", d0Pkg);
        putSafe(resp, "display0Activity", d0Act);
        putSafe(resp, "packageName", pkg);
        putSafe(resp, "error", "display0_conflict");
        return resp;
    }

    private static JSONObject errorJson(String message) {
        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", false);
        putSafe(resp, "error", message != null ? message : "error");
        return resp;
    }

    private static void putSafe(JSONObject obj, String key, Object value) {
        try {
            obj.put(key, value);
        } catch (Throwable ignored) {}
    }

    private static void sendJson(OutputStream out, int statusCode, JSONObject body) throws IOException {
        String raw = VScreenProtocol.formatHttpJsonResponse(statusCode, body.toString());
        out.write(raw.getBytes(StandardCharsets.UTF_8));
        out.flush();
    }

    private static String readAsciiLine(InputStream in) throws IOException {
        ByteArrayOutputStream baos = new ByteArrayOutputStream(128);
        int prev = -1;
        int cur;
        while ((cur = in.read()) != -1) {
            if (cur == '\n') {
                byte[] bytes = baos.toByteArray();
                int len = bytes.length;
                if (prev == '\r' && len > 0) len--;
                return new String(bytes, 0, len, StandardCharsets.US_ASCII);
            }
            baos.write(cur);
            prev = cur;
            if (baos.size() > 16 * 1024) break;
        }
        if (baos.size() == 0) return null;
        return baos.toString("US-ASCII");
    }

    private static String readFirstLineUtf8(InputStream in) {
        try {
            BufferedReader reader = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8));
            String line;
            while ((line = reader.readLine()) != null) {
                String trimmed = line.trim();
                if (!trimmed.isEmpty()) return trimmed;
            }
        } catch (IOException ignored) {}
        return "";
    }

    private static String readFileUtf8(String path) {
        File f = new File(path);
        if (!f.exists() || !f.isFile()) return "";
        try (FileInputStream fis = new FileInputStream(f);
             ByteArrayOutputStream baos = new ByteArrayOutputStream()) {
            byte[] buf = new byte[4096];
            int n;
            while ((n = fis.read(buf)) > 0) {
                baos.write(buf, 0, n);
            }
            return new String(baos.toByteArray(), StandardCharsets.UTF_8);
        } catch (IOException e) {
            return "";
        }
    }

    private static void sleepQuietly(long ms) {
        try {
            Thread.sleep(ms);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }

    private static final class CommandResult {
        final int exitCode;
        final String stdout;
        final String stderr;

        CommandResult(int exitCode, String stdout, String stderr) {
            this.exitCode = exitCode;
            this.stdout = stdout;
            this.stderr = stderr;
        }
    }

    private static CommandResult execCommand(String[] cmd, long timeoutMs) {
        try {
            java.lang.Process proc = new ProcessBuilder(cmd).start();
            ByteArrayOutputStream outBuf = new ByteArrayOutputStream();
            ByteArrayOutputStream errBuf = new ByteArrayOutputStream();
            Thread tOut = new Thread(() -> copyQuietly(proc.getInputStream(), outBuf));
            Thread tErr = new Thread(() -> copyQuietly(proc.getErrorStream(), errBuf));
            tOut.start();
            tErr.start();
            boolean finished = proc.waitFor(timeoutMs, TimeUnit.MILLISECONDS);
            if (!finished) {
                proc.destroyForcibly();
                return new CommandResult(-1, "", "timeout");
            }
            tOut.join(1000L);
            tErr.join(1000L);
            return new CommandResult(
                proc.exitValue(),
                new String(outBuf.toByteArray(), StandardCharsets.UTF_8),
                new String(errBuf.toByteArray(), StandardCharsets.UTF_8)
            );
        } catch (Throwable t) {
            return new CommandResult(-1, "", t.getMessage() != null ? t.getMessage() : t.toString());
        }
    }

    private static void copyQuietly(InputStream in, OutputStream out) {
        try {
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
            }
        } catch (IOException ignored) {}
    }
}
