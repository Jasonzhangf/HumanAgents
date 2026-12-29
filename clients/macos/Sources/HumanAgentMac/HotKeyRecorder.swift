import AppKit
import Carbon.HIToolbox

private final class KeyableRecorderWindow: NSWindow {
    override var canBecomeKey: Bool { true }
}

/// Small recorder panel: press a combo (must include ⌃/⌥/⌘) to replace the global hotkey.
final class HotKeyRecorderWindowController: NSWindowController, NSWindowDelegate {
    private let current: HotKeyConfig
    private let onSave: (HotKeyConfig) -> Void
    var onClose: (() -> Void)?

    private var localMonitor: Any?
    private let hintLabel = NSTextField(labelWithString: "")
    private let previewLabel = NSTextField(labelWithString: "")
    private let defaultButton = NSButton(title: "恢复默认 ⌥⌘H", target: nil, action: nil)
    private let cancelButton = NSButton(title: "取消", target: nil, action: nil)

    init(current: HotKeyConfig, onSave: @escaping (HotKeyConfig) -> Void) {
        self.current = current
        self.onSave = onSave
        let window = KeyableRecorderWindow(
            contentRect: NSRect(x: 0, y: 0, width: 420, height: 168),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.title = "全局快捷键"
        window.isReleasedWhenClosed = false
        window.center()
        super.init(window: window)
        window.delegate = self
        buildContent()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func buildContent() {
        guard let content = window?.contentView else { return }
        hintLabel.stringValue = "按下新的快捷键（需包含 ⌃、⌥ 或 ⌘；Esc 取消）"
        hintLabel.font = .systemFont(ofSize: 12.5, weight: .regular)
        hintLabel.textColor = .secondaryLabelColor

        previewLabel.stringValue = current.isEnabled ? current.displayString : "未启用"
        previewLabel.font = .systemFont(ofSize: 24, weight: .semibold)
        previewLabel.alignment = .center

        defaultButton.target = self
        defaultButton.action = #selector(handleDefault)
        cancelButton.target = self
        cancelButton.action = #selector(handleCancel)
        let buttons = NSStackView(views: [defaultButton, cancelButton])
        buttons.orientation = .horizontal
        buttons.spacing = 8

        let stack = NSStackView(views: [hintLabel, previewLabel, buttons])
        stack.orientation = .vertical
        stack.alignment = .centerX
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            stack.leadingAnchor.constraint(greaterThanOrEqualTo: content.leadingAnchor, constant: 16),
            stack.trailingAnchor.constraint(lessThanOrEqualTo: content.trailingAnchor, constant: -16),
        ])
    }

    override func showWindow(_ sender: Any?) {
        super.showWindow(sender)
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
        installMonitor()
    }

    private func installMonitor() {
        guard localMonitor == nil else { return }
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .flagsChanged]) { [weak self] event in
            guard let self else { return event }
            if event.type == .flagsChanged {
                self.previewLabel.stringValue = self.modifierPreview(event.modifierFlags)
                return nil
            }
            let keyCode = UInt32(event.keyCode)
            if keyCode == UInt32(kVK_Escape) {
                self.close()
                return nil
            }
            if keyCode == UInt32(kVK_ANSI_W), event.modifierFlags.contains(.command) {
                self.close()
                return nil
            }
            if let next = HotKeyConfig.from(keyCode: keyCode, cocoaModifiers: event.modifierFlags) {
                self.onSave(next)
                self.close()
            } else {
                NSSound.beep()
                self.hintLabel.stringValue = "快捷键必须包含 ⌃、⌥ 或 ⌘ 中至少一个"
            }
            return nil
        }
    }

    private func modifierPreview(_ flags: NSEvent.ModifierFlags) -> String {
        var out = ""
        if flags.contains(.control) { out += "⌃" }
        if flags.contains(.option) { out += "⌥" }
        if flags.contains(.shift) { out += "⇧" }
        if flags.contains(.command) { out += "⌘" }
        return out.isEmpty ? "…" : out
    }

    private func removeMonitor() {
        if let monitor = localMonitor {
            NSEvent.removeMonitor(monitor)
            localMonitor = nil
        }
    }

    @objc private func handleDefault() {
        onSave(.default)
        close()
    }

    @objc private func handleCancel() {
        close()
    }

    func windowWillClose(_ notification: Notification) {
        removeMonitor()
        onClose?()
    }
}