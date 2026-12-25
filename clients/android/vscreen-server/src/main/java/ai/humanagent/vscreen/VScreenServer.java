package ai.humanagent.vscreen;

import android.os.Process;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

/**
 * Clean-room MIT VirtualDisplay loopback HTTP server executed via:
 *   CLASSPATH=<dex> app_process /system/bin ai.humanagent.vscreen.VScreenServer --port 10087 --token <secret>
 */
public final class VScreenServer {
    private final int port;
    private final String token;
    private final VirtualDisplayHost displayHost;
    private final ExecutorService executor = Executors.newCachedThreadPool();
    private volatile boolean running = true;
    private ServerSocket serverSocket;

    public VScreenServer(int port, String token) {
        this.port = port;
        this.token = token;
        this.displayHost = new VirtualDisplayHost();
    }

    public static void main(String[] args) {
        int port = VScreenProtocol.DEFAULT_PORT;
        String token = "";
        String tokenFile = "";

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
            }
        }

        if (token.isEmpty() && !tokenFile.isEmpty()) {
            token = readFileUtf8(tokenFile).trim();
        }
        if (token.isEmpty()) {
            System.err.println("[vscreen] ERROR: missing --token or --token-file (fail-closed)");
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
        displayHost.destroyAll();
        executor.shutdownNow();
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
                default:
                    sendJson(out, 404, errorJson("not_found"));
                    break;
            }
        } catch (Throwable t) {
            System.err.println("[vscreen] request error: " + t.getMessage());
        }
    }

    private JSONObject handleHealth() {
        int uid = Process.myUid();
        Map<Integer, String> activePackages = queryDisplayPackages();
        String d0Pkg = activePackages.getOrDefault(0, "");

        JSONArray arr = new JSONArray();
        List<VirtualDisplayHost.DisplayEntry> entries = displayHost.listDisplays();
        for (VirtualDisplayHost.DisplayEntry entry : entries) {
            String pkg = activePackages.getOrDefault(entry.displayId, entry.lastPackageName);
            entry.lastPackageName = pkg;
            JSONObject obj = new JSONObject();
            putSafe(obj, "displayId", entry.displayId);
            putSafe(obj, "width", entry.width);
            putSafe(obj, "height", entry.height);
            putSafe(obj, "dpi", entry.dpi);
            putSafe(obj, "name", entry.name);
            putSafe(obj, "packageName", pkg);
            arr.put(obj);
        }

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "pid", Process.myPid());
        putSafe(resp, "uid", uid);
        putSafe(resp, "mode", VScreenProtocol.resolveMode(uid));
        putSafe(resp, "displays", arr);
        putSafe(resp, "display0Package", d0Pkg);
        return resp;
    }

    private JSONObject handleCreate(JSONObject req) {
        int width = req.optInt("width", VirtualDisplayHost.DEFAULT_WIDTH);
        int height = req.optInt("height", VirtualDisplayHost.DEFAULT_HEIGHT);
        int dpi = req.optInt("dpi", VirtualDisplayHost.DEFAULT_DPI);
        String name = req.optString("name", "");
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
        String pkg = req.optString("packageName", "").trim();
        String activity = req.optString("activity", "").trim();

        if (displayId <= 0) {
            return errorJson("invalid_display_id");
        }
        VirtualDisplayHost.DisplayEntry entry = displayHost.getDisplay(displayId);
        if (entry == null) {
            return errorJson("display_not_found");
        }
        if (!VScreenProtocol.isValidPackageName(pkg)) {
            return errorJson("invalid_package_name");
        }

        // Display 0 conflict guard: never steal an app the user is actively viewing on Display 0.
        Map<Integer, String> pkgs = queryDisplayPackages();
        String d0Pkg = pkgs.getOrDefault(0, "");
        if (VScreenProtocol.isDisplay0Conflict(pkg, d0Pkg)) {
            return conflictJson(displayId, pkg, d0Pkg);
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

        CommandResult amRes = execCommand(
            new String[] { "am", "start", "--display", String.valueOf(displayId), "-n", component },
            10_000L
        );
        if (amRes.exitCode != 0) {
            JSONObject err = errorJson("am_start_failed");
            putSafe(err, "exitCode", amRes.exitCode);
            putSafe(err, "detail", (amRes.stdout + " " + amRes.stderr).trim());
            return err;
        }

        // Brief wait so the Activity resumes on the VirtualDisplay and renders initial frame.
        sleepQuietly(700L);
        Map<Integer, String> afterPkgs = queryDisplayPackages();
        String activePkg = afterPkgs.getOrDefault(displayId, pkg);
        entry.lastPackageName = activePkg;

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "packageName", activePkg);
        putSafe(resp, "component", component);
        putSafe(resp, "display0Package", afterPkgs.getOrDefault(0, d0Pkg));
        putSafe(resp, "conflictPaused", false);
        return resp;
    }

    private JSONObject handleObserve(JSONObject req) {
        int displayId = req.optInt("displayId", -1);
        boolean includeTree = req.optBoolean("includeTree", true);
        boolean includeScreenshot = req.optBoolean("includeScreenshot", true);
        int maxWidth = req.optInt("maxWidth", 720);
        int quality = req.optInt("quality", 75);

        if (displayId <= 0) {
            return errorJson("invalid_display_id");
        }
        VirtualDisplayHost.DisplayEntry entry = displayHost.getDisplay(displayId);
        if (entry == null) {
            return errorJson("display_not_found");
        }

        Map<Integer, String> pkgs = queryDisplayPackages();
        String pkg = pkgs.getOrDefault(displayId, entry.lastPackageName);
        String d0Pkg = pkgs.getOrDefault(0, "");
        entry.lastPackageName = pkg;

        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "packageName", pkg);
        putSafe(resp, "display0Package", d0Pkg);
        putSafe(resp, "width", entry.width);
        putSafe(resp, "height", entry.height);

        if (includeScreenshot) {
            String b64 = displayHost.captureJpegBase64(displayId, maxWidth, quality);
            if (b64 != null) {
                putSafe(resp, "screenshotJpegBase64", b64);
            }
        }

        if (includeTree) {
            String dump = dumpUiTreeForDisplay(displayId);
            putSafe(resp, "uiTree", dump);
        }

        return resp;
    }

    private JSONObject handleAct(JSONObject req) {
        int displayId = req.optInt("displayId", -1);
        String action = req.optString("action", "").trim().toLowerCase(Locale.US);
        JSONObject args = req.optJSONObject("args");
        if (args == null) args = new JSONObject();
        String reqPkg = req.optString("packageName", "").trim();

        if (displayId <= 0) {
            return errorJson("invalid_display_id");
        }
        VirtualDisplayHost.DisplayEntry entry = displayHost.getDisplay(displayId);
        if (entry == null) {
            return errorJson("display_not_found");
        }

        Map<Integer, String> pkgs = queryDisplayPackages();
        String d0Pkg = pkgs.getOrDefault(0, "");
        String activePkg = !reqPkg.isEmpty() ? reqPkg : pkgs.getOrDefault(displayId, entry.lastPackageName);

        // Display 0 conflict guard before injecting any input event.
        if (VScreenProtocol.isDisplay0Conflict(activePkg, d0Pkg)) {
            return conflictJson(displayId, activePkg, d0Pkg);
        }

        CommandResult res;
        String dIdStr = String.valueOf(displayId);
        switch (action) {
            case "tap": {
                int x = args.optInt("x", -1);
                int y = args.optInt("y", -1);
                if (x < 0 || y < 0) return errorJson("invalid_tap_coordinates");
                res = execCommand(
                    new String[] { "input", "-d", dIdStr, "tap", String.valueOf(x), String.valueOf(y) },
                    5_000L
                );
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
                    new String[] {
                        "input", "-d", dIdStr, "swipe",
                        String.valueOf(x), String.valueOf(y),
                        String.valueOf(x2), String.valueOf(y2),
                        String.valueOf(durationMs)
                    },
                    8_000L
                );
                break;
            }
            case "keyevent": {
                String keycode = args.optString("keycode", "").trim();
                if (!VScreenProtocol.isValidKeycode(keycode)) return errorJson("invalid_keycode");
                res = execCommand(
                    new String[] { "input", "-d", dIdStr, "keyevent", keycode },
                    5_000L
                );
                break;
            }
            case "text": {
                String text = args.optString("text", "");
                if (text.isEmpty()) return errorJson("empty_text");
                if (VScreenProtocol.containsNonAscii(text)) {
                    // Unicode/CJK fallback: copy via service/cmd clipboard then paste KEYCODE_PASTE (279).
                    res = injectUnicodeTextViaClipboard(dIdStr, text);
                } else {
                    String encoded = VScreenProtocol.encodeInputTextAscii(text);
                    res = execCommand(
                        new String[] { "input", "-d", dIdStr, "text", encoded },
                        5_000L
                    );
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
        putSafe(resp, "packageName", activePkg);
        putSafe(resp, "conflictPaused", false);
        return resp;
    }

    private CommandResult injectUnicodeTextViaClipboard(String displayIdStr, String text) {
        // Android 12+ supports `cmd clipboard set-text` on shell/root; gracefully try paste afterwards.
        CommandResult setClip = execCommand(new String[] { "cmd", "clipboard", "set-text", text }, 4_000L);
        if (setClip.exitCode != 0) {
            // Secondary fallback: `am broadcast` is avoided to stay clean-room without helper IME dependency.
            return setClip;
        }
        return execCommand(new String[] { "input", "-d", displayIdStr, "keyevent", "279" }, 5_000L);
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

    private Map<Integer, String> queryDisplayPackages() {
        CommandResult act = execCommand(new String[] { "dumpsys", "activity", "activities" }, 5_000L);
        Map<Integer, String> map = VScreenProtocol.parseDisplayPackages(act.stdout);
        if (!map.containsKey(0)) {
            CommandResult win = execCommand(new String[] { "dumpsys", "window", "displays" }, 5_000L);
            String d0 = VScreenProtocol.parseWindowDisplayFocusPackage(win.stdout, 0);
            if (!d0.isEmpty()) map.put(0, d0);
        }
        return map;
    }

    private String dumpUiTreeForDisplay(int displayId) {
        // Try display-aware uiautomator dump first; fall back to standard dump file.
        String dumpPath = "/data/local/tmp/ha_vscreen_dump_" + displayId + ".xml";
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

    private static JSONObject conflictJson(int displayId, String pkg, String d0Pkg) {
        JSONObject resp = new JSONObject();
        putSafe(resp, "ok", false);
        putSafe(resp, "conflictPaused", true);
        putSafe(resp, "displayId", displayId);
        putSafe(resp, "foregroundDisplay0", d0Pkg);
        putSafe(resp, "display0Package", d0Pkg);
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
