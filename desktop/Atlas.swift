import AppKit
import WebKit

private let board = URL(string: "http://127.0.0.1:47833/")!

private func localPage(_ url: URL?) -> Bool {
    guard let url = url else { return false }
    return url.scheme == "http" && url.host == "127.0.0.1" && url.port == 47833
        && url.user == nil && url.password == nil && url.path == "/"
}

// The existing React client sends the same bounded window messages on both platforms.
private let bridge = """
(() => {
    if (location.origin !== 'http://127.0.0.1:47833' || location.pathname !== '/') return;
    const messages = new EventTarget();
    messages.postMessage = data => window.webkit.messageHandlers.atlas.postMessage(data);
    window.chrome = window.chrome || {};
    window.chrome.webview = messages;
})();
"""

final class Atlas: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKScriptMessageHandler {
    private var window: NSWindow!
    private var web: WKWebView!
    private let service = Process()
    private let lifetime = Pipe()
    private var pinItem: NSMenuItem!
    private var pinned = UserDefaults.standard.bool(forKey: "pinned")
    private var quitting = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        let menu = NSMenu()
        let appMenu = NSMenu(title: "Atlas")
        let appItem = menu.addItem(withTitle: "Atlas", action: nil, keyEquivalent: "")
        appItem.submenu = appMenu
        appMenu.addItem(withTitle: "Quit Atlas", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let edit = NSMenu(title: "Edit")
        menu.addItem(withTitle: "Edit", action: nil, keyEquivalent: "").submenu = edit
        for (label, command, key) in [("Undo","undo:","z"), ("Redo","redo:","Z"),
                                      ("Cut","cut:","x"), ("Copy","copy:","c"),
                                      ("Paste","paste:","v"), ("Select All","selectAll:","a")] {
            edit.addItem(withTitle: label, action: NSSelectorFromString(command), keyEquivalent: key)
        }
        let view = NSMenu(title: "View")
        menu.addItem(withTitle: "View", action: nil, keyEquivalent: "").submenu = view
        pinItem = view.addItem(withTitle: "Always on Top", action: #selector(togglePin), keyEquivalent: "")
        pinItem.target = self
        view.addItem(withTitle: "Reload Atlas", action: #selector(reloadPage), keyEquivalent: "r").target = self
        view.addItem(withTitle: "Notifications", action: #selector(inbox), keyEquivalent: "i").target = self
        NSApp.mainMenu = menu

        let config = WKWebViewConfiguration()
        config.userContentController.add(self, name: "atlas")
        config.userContentController.addUserScript(WKUserScript(source: bridge,
            injectionTime: .atDocumentStart, forMainFrameOnly: true))
        web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = self
        let screen = NSScreen.main?.visibleFrame.size ?? NSSize(width: 1280, height: 800)
        window = NSWindow(contentRect: NSMakeRect(0, 0, min(1440, screen.width * 0.92),
            min(950, screen.height * 0.88)), styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        window.title = "Atlas"
        window.isReleasedWhenClosed = false
        window.contentMinSize = NSSize(width: 650, height: 450)
        window.contentView = web
        window.center()
        window.setFrameAutosaveName("AtlasWorkspace")
        applyPin()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        guard let root = Bundle.main.resourceURL,
              let python = Bundle.main.object(forInfoDictionaryKey: "AtlasPython") as? String else {
            fail("Rebuild Atlas.app from the extracted Atlas folder.")
            return
        }
        NSApp.applicationIconImage = NSImage(contentsOf: root.appendingPathComponent("ui/atlas-mark.png"))
        let output = Pipe()
        service.executableURL = URL(fileURLWithPath: python)
        service.arguments = ["-B", root.appendingPathComponent("atlas.py").path, "--desktop-service"]
        service.currentDirectoryURL = root
        service.standardOutput = output
        service.standardInput = lifetime
        do { try service.run() } catch {
            fail("Could not launch Python. Rebuild Atlas.app with Python 3.11 or newer.")
            return
        }
        DispatchQueue.global().async {
            let bytes = output.fileHandleForReading.availableData
            let ready = String(decoding: bytes, as: UTF8.self).hasPrefix("Atlas is ready")
            DispatchQueue.main.async {
                if ready { self.web.load(URLRequest(url: board)) }
                else { self.fail("Atlas could not start. Check port 47833 and your project data, then reopen the app.") }
            }
        }
    }

    private func fail(_ message: String) {
        if quitting { return }
        let alert = NSAlert()
        alert.messageText = "Atlas could not open"
        alert.informativeText = message
        alert.runModal()
        NSApp.terminate(nil)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    func applicationWillTerminate(_ notification: Notification) {
        quitting = true
        lifetime.fileHandleForWriting.closeFile()
        web?.configuration.userContentController.removeScriptMessageHandler(forName: "atlas")
    }
    func applicationDidBecomeActive(_ notification: Notification) {
        NSApp.dockTile.badgeLabel = nil
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        decisionHandler(action.targetFrame?.isMainFrame == true && localPage(action.request.url) ? .allow : .cancel)
    }

    private func send(_ payload: [String: Any]) {
        guard localPage(web.url), let data = try? JSONSerialization.data(withJSONObject: payload) else { return }
        let json = String(decoding: data, as: UTF8.self)
        web.evaluateJavaScript("window.chrome.webview.dispatchEvent(new MessageEvent('message',{data:\(json)}))",
                               completionHandler: nil)
    }
    private func applyPin() {
        window.level = pinned ? .floating : .normal
        pinItem.state = pinned ? .on : .off
        send(["type":"atlas:state", "pinned":pinned, "customChrome":false])
    }
    @objc private func togglePin() {
        pinned.toggle()
        UserDefaults.standard.set(pinned, forKey: "pinned")
        applyPin()
    }
    @objc private func inbox() { send(["type":"atlas:open-notifications"]) }
    @objc private func reloadPage() {
        web.evaluateJavaScript("Promise.resolve(window.atlasInlineDraft?.finish() ?? true).then(ok=>{if(ok) location.reload()})",
                               completionHandler: nil)
    }
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "atlas", message.frameInfo.isMainFrame, localPage(message.frameInfo.request.url),
              localPage(web.url) else { return }
        if let name = message.body as? String {
            switch name {
            case "atlas:state": applyPin()
            case "atlas:toggle-pin": togglePin()
            case "atlas:reload": web.reload()
            default: break
            }
        } else if let packet = message.body as? [String: Any],
                  packet["type"] as? String == "atlas:notifications",
                  let count = packet["count"] as? Int, count > 0 {
            if packet["sound"] as? Bool == true { NSSound.beep() }
            if !NSApp.isActive && packet["background"] as? Bool == true {
                NSApp.dockTile.badgeLabel = count > 99 ? "99+" : String(count)
                NSApp.requestUserAttention(.informationalRequest)
            }
        }
    }
}

let application = NSApplication.shared
let delegate = Atlas()
application.setActivationPolicy(.regular)
application.delegate = delegate
application.run()
