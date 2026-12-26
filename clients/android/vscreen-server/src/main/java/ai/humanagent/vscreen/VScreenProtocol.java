package ai.humanagent.vscreen;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HashMap;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure protocol, auth, parsing, and sanitization helpers for VScreenServer.
 * Clean-room MIT implementation.
 */
public final class VScreenProtocol {
    public static final int DEFAULT_PORT = 10087;
    public static final int MAX_BODY_BYTES = 2 * 1024 * 1024;
    public static final String TOKEN_HEADER = "x-ha-vscreen-token";
    public static final String AUTH_HEADER = "authorization";

    private static final Pattern DISPLAY_HEADER_PATTERN =
        Pattern.compile("^\\s*Display\\s+#(\\d+)\\b.*");
    private static final Pattern ACTIVITY_RECORD_PATTERN =
        Pattern.compile("(?:topResumedActivity|mResumedActivity|ResumedActivity|mFocusedApp|mCurrentFocus)[=:\\s]+.*?(?:u\\d+\\s+|\\s)([a-zA-Z0-9._]+)/([a-zA-Z0-9._$]+)");
    private static final Pattern PACKAGE_NAME_PATTERN =
        Pattern.compile("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z0-9_]+)+$");
    private static final Pattern COMPONENT_PATTERN =
        Pattern.compile("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z0-9_]+)+/[a-zA-Z0-9._$]+$");
    private static final Pattern KEYCODE_PATTERN =
        Pattern.compile("^[A-Za-z0-9_]+$");

    private VScreenProtocol() {}

    /**
     * Constant-time token validation against X-HA-VScreen-Token or Authorization: Bearer.
     * Fails closed if expected token is empty or blank.
     */
    public static boolean validateToken(
        String expectedToken,
        String xTokenHeader,
        String authorizationHeader
    ) {
        if (expectedToken == null) return false;
        String expected = expectedToken.trim();
        if (expected.isEmpty()) return false;

        byte[] expectedBytes = expected.getBytes(StandardCharsets.UTF_8);

        if (xTokenHeader != null) {
            String candidate = xTokenHeader.trim();
            if (!candidate.isEmpty() && MessageDigest.isEqual(
                expectedBytes, candidate.getBytes(StandardCharsets.UTF_8)
            )) {
                return true;
            }
        }

        if (authorizationHeader != null) {
            String trimmed = authorizationHeader.trim();
            if (trimmed.length() > 7 && trimmed.substring(0, 7).equalsIgnoreCase("Bearer ")) {
                String bearer = trimmed.substring(7).trim();
                if (!bearer.isEmpty() && MessageDigest.isEqual(
                    expectedBytes, bearer.getBytes(StandardCharsets.UTF_8)
                )) {
                    return true;
                }
            }
        }

        return false;
    }

    /**
     * Parsed foreground package and activity pair for a display.
     */
    public static final class DisplayForeground {
        public final String packageName;
        public final String activity;

        public DisplayForeground(String packageName, String activity) {
            this.packageName = packageName != null ? packageName : "";
            this.activity = activity != null ? activity : "";
        }

        public String component() {
            if (packageName.isEmpty()) return "";
            return activity.isEmpty() ? packageName : (packageName + "/" + activity);
        }
    }

    /**
     * Parses `dumpsys activity activities` output and returns a map of displayId -> (package, activity).
     */
    public static Map<Integer, DisplayForeground> parseDisplayForegrounds(String dumpsysOutput) {
        Map<Integer, DisplayForeground> result = new HashMap<>();
        if (dumpsysOutput == null || dumpsysOutput.isEmpty()) {
            return result;
        }

        int currentDisplay = -1;
        String[] lines = dumpsysOutput.split("\\r?\\n");
        for (String line : lines) {
            Matcher header = DISPLAY_HEADER_PATTERN.matcher(line);
            if (header.matches()) {
                try {
                    currentDisplay = Integer.parseInt(header.group(1));
                } catch (NumberFormatException ignored) {
                    currentDisplay = -1;
                }
                continue;
            }
            if (currentDisplay < 0) {
                continue;
            }
            // Prefer topResumedActivity / ResumedActivity; keep first hit per display
            if (result.containsKey(currentDisplay)) {
                continue;
            }
            Matcher act = ACTIVITY_RECORD_PATTERN.matcher(line);
            if (act.find()) {
                String pkg = act.group(1);
                String cls = act.group(2);
                if (isValidPackageName(pkg)) {
                    result.put(currentDisplay, new DisplayForeground(pkg, cls != null ? cls : ""));
                }
            }
        }
        return result;
    }

    /**
     * Parses `dumpsys activity activities` output and returns a map of displayId -> foreground package.
     */
    public static Map<Integer, String> parseDisplayPackages(String dumpsysOutput) {
        Map<Integer, String> result = new HashMap<>();
        for (Map.Entry<Integer, DisplayForeground> e : parseDisplayForegrounds(dumpsysOutput).entrySet()) {
            result.put(e.getKey(), e.getValue().packageName);
        }
        return result;
    }

    public static String parseDisplayForegroundPackage(String dumpsysOutput, int displayId) {
        DisplayForeground fg = parseDisplayForegrounds(dumpsysOutput).get(displayId);
        return fg != null ? fg.packageName : "";
    }

    /**
     * Parses `dumpsys window displays` fallback when activity dump does not list a resumed app.
     */
    public static DisplayForeground parseWindowDisplayFocus(String dumpsysWindow, int displayId) {
        if (dumpsysWindow == null || dumpsysWindow.isEmpty()) return null;
        String[] lines = dumpsysWindow.split("\\r?\\n");
        int currentDisplay = -1;
        Pattern mDisplayPattern = Pattern.compile("\\bmDisplayId\\s*=\\s*(\\d+)");
        for (String line : lines) {
            Matcher dm = mDisplayPattern.matcher(line);
            if (dm.find()) {
                try {
                    currentDisplay = Integer.parseInt(dm.group(1));
                } catch (NumberFormatException ignored) {
                    currentDisplay = -1;
                }
                continue;
            }
            if (currentDisplay != displayId) continue;
            if (line.contains("mCurrentFocus=") || line.contains("mFocusedApp=")) {
                Matcher act = ACTIVITY_RECORD_PATTERN.matcher(line);
                if (act.find()) {
                    String pkg = act.group(1);
                    String cls = act.group(2);
                    if (isValidPackageName(pkg)) {
                        return new DisplayForeground(pkg, cls != null ? cls : "");
                    }
                }
            }
        }
        return null;
    }

    public static String parseWindowDisplayFocusPackage(String dumpsysWindow, int displayId) {
        DisplayForeground fg = parseWindowDisplayFocus(dumpsysWindow, displayId);
        return fg != null ? fg.packageName : "";
    }

    public static boolean isDisplay0Conflict(String targetPackage, String display0Package) {
        if (targetPackage == null || display0Package == null) return false;
        String target = targetPackage.trim();
        String d0 = display0Package.trim();
        if (target.isEmpty() || d0.isEmpty()) return false;
        return target.equals(d0);
    }

    public static boolean isValidPackageName(String pkg) {
        if (pkg == null || pkg.length() > 160) return false;
        return PACKAGE_NAME_PATTERN.matcher(pkg).matches();
    }

    public static boolean isValidComponent(String component) {
        if (component == null || component.length() > 260) return false;
        return COMPONENT_PATTERN.matcher(component).matches();
    }

    public static boolean isValidKeycode(String keycode) {
        if (keycode == null || keycode.isEmpty() || keycode.length() > 64) return false;
        return KEYCODE_PATTERN.matcher(keycode).matches();
    }

    public static boolean containsNonAscii(String text) {
        if (text == null) return false;
        for (int i = 0; i < text.length(); i++) {
            if (text.charAt(i) > 0x7F) return true;
        }
        return false;
    }

    public static boolean needsClipboardInput(String text) {
        if (text == null) return false;
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c > 0x7F || c < 0x20) return true;
            if (c == '\'' || c == '"' || c == '\\' || c == '$' || c == '`' || c == ';' || c == '&' || c == '|' || c == '(' || c == ')' || c == '<' || c == '>') {
                return true;
            }
        }
        return false;
    }

    /**
     * Escapes text for Android `input text` (ASCII printable, spaces as %s).
     */
    public static String encodeInputTextAscii(String text) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c == ' ') {
                sb.append("%s");
            } else if (c >= 0x21 && c <= 0x7E) {
                sb.append(c);
            }
        }
        return sb.toString();
    }

    public static String jsonEscape(String s) {
        if (s == null) return "";
        StringBuilder sb = new StringBuilder(s.length() + 8);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '\\': sb.append("\\\\"); break;
                case '"': sb.append("\\\""); break;
                case '\b': sb.append("\\b"); break;
                case '\f': sb.append("\\f"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default:
                    if (c < 0x20) {
                        sb.append(String.format("\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
            }
        }
        return sb.toString();
    }

    public static String httpReasonPhrase(int statusCode) {
        switch (statusCode) {
            case 200: return "OK";
            case 400: return "Bad Request";
            case 401: return "Unauthorized";
            case 404: return "Not Found";
            case 405: return "Method Not Allowed";
            case 413: return "Payload Too Large";
            case 500: return "Internal Server Error";
            default: return "OK";
        }
    }

    public static String formatHttpJsonResponse(int statusCode, String jsonBody) {
        byte[] bodyBytes = (jsonBody != null ? jsonBody : "{}").getBytes(StandardCharsets.UTF_8);
        return "HTTP/1.1 " + statusCode + " " + httpReasonPhrase(statusCode) + "\r\n"
            + "Content-Type: application/json; charset=utf-8\r\n"
            + "Content-Length: " + bodyBytes.length + "\r\n"
            + "Connection: close\r\n"
            + "Cache-Control: no-store\r\n"
            + "\r\n"
            + (jsonBody != null ? jsonBody : "{}");
    }

    public static String resolveMode(int uid) {
        return uid == 0 ? "root" : "shizuku_adb";
    }
}
