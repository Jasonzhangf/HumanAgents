import AppKit
import Carbon.HIToolbox

enum HotKeyStorage {
    static let enabledKey = "ai.humanagent.mac.hotkey.enabled"
    static let keyCodeKey = "ai.humanagent.mac.hotkey.keyCode"
    static let modifiersKey = "ai.humanagent.mac.hotkey.modifiers"
}

/// User-configurable global show/hide hotkey (Carbon `RegisterEventHotKey` representation).
struct HotKeyConfig: Equatable {
    var keyCode: UInt32
    var carbonModifiers: UInt32
    var isEnabled: Bool

    static let defaultKeyCode = UInt32(kVK_ANSI_H)
    static let defaultCarbonModifiers = UInt32(cmdKey | optionKey)
    static let `default` = HotKeyConfig(
        keyCode: defaultKeyCode,
        carbonModifiers: defaultCarbonModifiers,
        isEnabled: true
    )

    static func load(from defaults: UserDefaults = .standard) -> HotKeyConfig {
        let hasStored = defaults.object(forKey: HotKeyStorage.enabledKey) != nil
            || defaults.object(forKey: HotKeyStorage.keyCodeKey) != nil
            || defaults.object(forKey: HotKeyStorage.modifiersKey) != nil
        guard hasStored else { return .default }
        let enabled = defaults.object(forKey: HotKeyStorage.enabledKey) == nil
            ? true
            : defaults.bool(forKey: HotKeyStorage.enabledKey)
        let keyCode = UInt32(defaults.object(forKey: HotKeyStorage.keyCodeKey) as? Int ?? Int(defaultKeyCode))
        let modifiers = UInt32(defaults.object(forKey: HotKeyStorage.modifiersKey) as? Int ?? Int(defaultCarbonModifiers))
        return HotKeyConfig(keyCode: keyCode, carbonModifiers: modifiers & 0xFFFF, isEnabled: enabled)
    }

    func save(to defaults: UserDefaults = .standard) {
        defaults.set(isEnabled, forKey: HotKeyStorage.enabledKey)
        defaults.set(Int(keyCode), forKey: HotKeyStorage.keyCodeKey)
        defaults.set(Int(carbonModifiers), forKey: HotKeyStorage.modifiersKey)
    }

    static func carbonModifiers(from flags: NSEvent.ModifierFlags) -> UInt32 {
        var mask: UInt32 = 0
        if flags.contains(.command) { mask |= UInt32(cmdKey) }
        if flags.contains(.option) { mask |= UInt32(optionKey) }
        if flags.contains(.control) { mask |= UInt32(controlKey) }
        if flags.contains(.shift) { mask |= UInt32(shiftKey) }
        return mask
    }

    /// Builds a hotkey from a recorded key event; requires at least one of ⌃ ⌥ ⌘ so a plain key
    /// can never be registered as a global system-wide shortcut.
    static func from(keyCode: UInt32, cocoaModifiers: NSEvent.ModifierFlags, isEnabled: Bool = true) -> HotKeyConfig? {
        let mask = carbonModifiers(from: cocoaModifiers)
        let required = UInt32(cmdKey | optionKey | controlKey)
        guard mask & required != 0 else { return nil }
        return HotKeyConfig(keyCode: keyCode, carbonModifiers: mask, isEnabled: isEnabled)
    }

    var displayString: String {
        HotKeyConfig.displayString(keyCode: keyCode, carbonModifiers: carbonModifiers)
    }

    static func displayString(keyCode: UInt32, carbonModifiers: UInt32) -> String {
        var out = ""
        if carbonModifiers & UInt32(controlKey) != 0 { out += "⌃" }
        if carbonModifiers & UInt32(optionKey) != 0 { out += "⌥" }
        if carbonModifiers & UInt32(shiftKey) != 0 { out += "⇧" }
        if carbonModifiers & UInt32(cmdKey) != 0 { out += "⌘" }
        out += keyLabel(forKeyCode: keyCode)
        return out
    }

    static func keyLabel(forKeyCode keyCode: UInt32) -> String {
        if let label = keyLabels[Int(keyCode)] { return label }
        return "Key\(keyCode)"
    }

    private static let keyLabels: [Int: String] = [
        kVK_ANSI_A: "A", kVK_ANSI_S: "S", kVK_ANSI_D: "D", kVK_ANSI_F: "F",
        kVK_ANSI_H: "H", kVK_ANSI_G: "G", kVK_ANSI_Z: "Z", kVK_ANSI_X: "X",
        kVK_ANSI_C: "C", kVK_ANSI_V: "V", kVK_ANSI_B: "B", kVK_ANSI_Q: "Q",
        kVK_ANSI_W: "W", kVK_ANSI_E: "E", kVK_ANSI_R: "R", kVK_ANSI_Y: "Y",
        kVK_ANSI_T: "T", kVK_ANSI_1: "1", kVK_ANSI_2: "2", kVK_ANSI_3: "3",
        kVK_ANSI_4: "4", kVK_ANSI_6: "6", kVK_ANSI_5: "5", kVK_ANSI_Equal: "=",
        kVK_ANSI_9: "9", kVK_ANSI_7: "7", kVK_ANSI_Minus: "-", kVK_ANSI_8: "8",
        kVK_ANSI_0: "0", kVK_ANSI_RightBracket: "]", kVK_ANSI_O: "O", kVK_ANSI_U: "U",
        kVK_ANSI_LeftBracket: "[", kVK_ANSI_I: "I", kVK_ANSI_P: "P", kVK_ANSI_L: "L",
        kVK_ANSI_J: "J", kVK_ANSI_Quote: "'", kVK_ANSI_K: "K", kVK_ANSI_Semicolon: ";",
        kVK_ANSI_Backslash: "\\", kVK_ANSI_Comma: ",", kVK_ANSI_Slash: "/", kVK_ANSI_N: "N",
        kVK_ANSI_M: "M", kVK_ANSI_Period: ".", kVK_ANSI_Grave: "`",
        kVK_Tab: "Tab", kVK_Space: "Space", kVK_Return: "↩", kVK_Escape: "⎋",
        kVK_Delete: "⌫", kVK_ForwardDelete: "⌦",
        kVK_LeftArrow: "←", kVK_RightArrow: "→", kVK_DownArrow: "↓", kVK_UpArrow: "↑",
        kVK_F1: "F1", kVK_F2: "F2", kVK_F3: "F3", kVK_F4: "F4", kVK_F5: "F5", kVK_F6: "F6",
        kVK_F7: "F7", kVK_F8: "F8", kVK_F9: "F9", kVK_F10: "F10", kVK_F11: "F11", kVK_F12: "F12",
    ]
}