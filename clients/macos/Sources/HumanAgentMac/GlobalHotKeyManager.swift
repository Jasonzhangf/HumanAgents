import Carbon.HIToolbox
import Foundation

/// Registers/unregisters the single system-wide show/hide hotkey through Carbon.
final class GlobalHotKeyManager {
    private var hotKeyRef: EventHotKeyRef?
    private var handlerRef: EventHandlerRef?
    private(set) var registeredConfig: HotKeyConfig?
    var onPressed: (() -> Void)?

    private static let signature: OSType = 0x4841484B // 'HAHK'
    private static let hotKeyID: UInt32 = 1

    private static let eventHandler: EventHandlerUPP = { _, event, userData in
        guard let userData, let event else { return OSStatus(eventNotHandledErr) }
        var hotKeyID = EventHotKeyID()
        let status = GetEventParameter(
            event,
            EventParamName(kEventParamDirectObject),
            EventParamType(typeEventHotKeyID),
            nil,
            MemoryLayout<EventHotKeyID>.size,
            nil,
            &hotKeyID
        )
        guard status == noErr,
              hotKeyID.signature == GlobalHotKeyManager.signature,
              hotKeyID.id == GlobalHotKeyManager.hotKeyID else {
            return OSStatus(eventNotHandledErr)
        }
        let manager = Unmanaged<GlobalHotKeyManager>.fromOpaque(userData).takeUnretainedValue()
        DispatchQueue.main.async {
            manager.onPressed?()
        }
        return noErr
    }

    @discardableResult
    func apply(_ config: HotKeyConfig) -> Bool {
        unregister()
        guard config.isEnabled else { return true }
        if handlerRef == nil {
            var spec = EventTypeSpec(
                eventClass: OSType(kEventClassKeyboard),
                eventKind: UInt32(kEventHotKeyPressed)
            )
            let status = InstallEventHandler(
                GetEventDispatcherTarget(),
                Self.eventHandler,
                1,
                &spec,
                Unmanaged.passUnretained(self).toOpaque(),
                &handlerRef
            )
            guard status == noErr else { return false }
        }
        let id = EventHotKeyID(signature: Self.signature, id: Self.hotKeyID)
        let status = RegisterEventHotKey(
            config.keyCode,
            config.carbonModifiers,
            id,
            GetEventDispatcherTarget(),
            0,
            &hotKeyRef
        )
        guard status == noErr else { return false }
        registeredConfig = config
        return true
    }

    func unregister() {
        if let ref = hotKeyRef {
            UnregisterEventHotKey(ref)
            hotKeyRef = nil
        }
        registeredConfig = nil
    }

    deinit {
        unregister()
        if let handler = handlerRef {
            RemoveEventHandler(handler)
        }
    }
}