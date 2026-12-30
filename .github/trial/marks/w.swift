// Shows one page in a WKWebView for some seconds.
import Cocoa
import WebKit
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let window = NSWindow(contentRect: NSRect(x: 40, y: 40, width: 1100, height: 700),
                      styleMask: [.titled], backing: .buffered, defer: false)
let view = WKWebView(frame: window.contentView!.bounds)
window.contentView!.addSubview(view)
let page = URL(fileURLWithPath: CommandLine.arguments[1])
var parts = URLComponents(url: page, resolvingAgainstBaseURL: false)!
parts.query = CommandLine.arguments[2]
view.loadFileURL(parts.url!, allowingReadAccessTo: page.deletingLastPathComponent())
window.level = .floating
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
DispatchQueue.main.asyncAfter(deadline: .now() + 5) {
    view.evaluateJavaScript("document.hidden + ' frames ' + window.frames60") { r, _ in
        FileHandle.standardError.write("hidden \(r ?? "?")\n".data(using: .utf8)!)
    }
}
app.run()
