import AppKit

/// Menu bar extra (`NSStatusItem`): status dot, pending approval count and shell actions.
final class StatusItemController: NSObject, NSMenuDelegate {
    var currentStatus: (() -> ShellStatus)?
    var hotKeyDisplay: (() -> String)?
    var isLoginItemEnabled: (() -> Bool)?

    var onOpenMain: (() -> Void)?
    var onOpenApprovals: (() -> Void)?
    var onSwitchLocal: (() -> Void)?
    var onPromptSwitchEndpoint: (() -> Void)?
    var onRestartDaemon: (() -> Void)?
    var onCheckUpdate: (() -> Void)?
    var onOpenHotKeySettings: (() -> Void)?
    var onSetLoginItem: ((Bool) -> Void)?

    private let statusItem: NSStatusItem
    private let menu = NSMenu()

    override init() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        super.init()
        menu.delegate = self
        menu.autoenablesItems = false
        statusItem.menu = menu
        statusItem.button?.imagePosition = .imageLeft
    }

    /// Green healthy / red problem-or-offline / gray unknown status dot.
    static func dotImage(indicator: StatusIndicator, diameter: CGFloat = 9) -> NSImage {
        let side = diameter + 5
        let image = NSImage(size: NSSize(width: side, height: side), flipped: false) { _ in
            let color: NSColor
            switch indicator {
            case .healthy:
                color = NSColor(srgbRed: 0x63 / 255.0, green: 0xC7 / 255.0, blue: 0x9B / 255.0, alpha: 1)
            case .problem:
                color = NSColor(srgbRed: 0xEE / 255.0, green: 0x81 / 255.0, blue: 0x78 / 255.0, alpha: 1)
            case .unknown:
                color = NSColor(srgbRed: 0x85 / 255.0, green: 0x8D / 255.0, blue: 0x96 / 255.0, alpha: 1)
            }
            color.setFill()
            NSBezierPath(ovalIn: NSRect(x: 2.5, y: 2.5, width: diameter, height: diameter)).fill()
            return true
        }
        image.isTemplate = false
        return image
    }

    func update(_ status: ShellStatus) {
        guard let button = statusItem.button else { return }
        button.image = Self.dotImage(indicator: ShellStatusRules.indicator(for: status))
        button.title = ShellStatusRules.menuBarTitle(pendingCount: status.pendingCount)
        button.imagePosition = button.title.isEmpty ? .imageOnly : .imageLeft
        button.toolTip = "HumanAgent · \(ShellStatusRules.connectionLabel(status.connection)) · \(status.endpoint)"
        button.setAccessibilityLabel("HumanAgent \(ShellStatusRules.connectionLabel(status.connection)) \(ShellStatusRules.approvalSummary(pendingCount: status.pendingCount))")
    }

    // MARK: - NSMenuDelegate

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let status = currentStatus?() ?? ShellStatus()

        menu.addItem(makeItem("打开 HumanAgent", action: #selector(handleOpenMain)))
        menu.addItem(makeItem("本机状态：\(ShellStatusRules.connectionLabel(status.connection)) · \(status.endpoint)", action: nil, enabled: false))
        let approvals = makeItem(
            ShellStatusRules.approvalSummary(pendingCount: status.pendingCount),
            action: status.pendingCount > 0 ? #selector(handleOpenApprovals) : nil,
            enabled: status.pendingCount > 0
        )
        menu.addItem(approvals)
        menu.addItem(.separator())

        let nodeItem = NSMenuItem(title: "切换节点", action: nil, keyEquivalent: "")
        let nodeMenu = NSMenu(title: "切换节点")
        let local = makeItem("本机 (127.0.0.1:10086)", action: #selector(handleSwitchLocal))
        local.state = status.endpoint == DaemonRules.defaultLocalEndpoint ? .on : .off
        nodeMenu.addItem(local)
        nodeMenu.addItem(makeItem("切换节点…", action: #selector(handlePromptSwitch)))
        nodeItem.submenu = nodeMenu
        menu.addItem(nodeItem)

        menu.addItem(makeItem("重启本机守护进程", action: #selector(handleRestartDaemon)))
        if onCheckUpdate != nil {
            menu.addItem(makeItem("检查更新…", action: #selector(handleCheckUpdate)))
        }
        menu.addItem(.separator())

        let hotKeyText = hotKeyDisplay?() ?? HotKeyConfig.default.displayString
        menu.addItem(makeItem("全局快捷键：\(hotKeyText)…", action: #selector(handleHotKeySettings)))
        let loginItem = makeItem("登录时自动启动", action: #selector(handleToggleLoginItem))
        loginItem.state = (isLoginItemEnabled?() ?? false) ? .on : .off
        menu.addItem(loginItem)
        menu.addItem(.separator())

        let quit = makeItem("退出 HumanAgent", action: #selector(handleQuit))
        menu.addItem(quit)
    }

    private func makeItem(_ title: String, action: Selector?, enabled: Bool = true) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
        item.target = self
        item.isEnabled = enabled
        return item
    }

    @objc private func handleOpenMain() { onOpenMain?() }
    @objc private func handleOpenApprovals() { onOpenApprovals?() }
    @objc private func handleSwitchLocal() { onSwitchLocal?() }
    @objc private func handlePromptSwitch() { onPromptSwitchEndpoint?() }
    @objc private func handleRestartDaemon() { onRestartDaemon?() }
    @objc private func handleCheckUpdate() { onCheckUpdate?() }
    @objc private func handleHotKeySettings() { onOpenHotKeySettings?() }

    @objc private func handleToggleLoginItem() {
        let currentlyEnabled = isLoginItemEnabled?() ?? false
        onSetLoginItem?(!currentlyEnabled)
    }

    @objc private func handleQuit() {
        NSApp.terminate(nil)
    }
}