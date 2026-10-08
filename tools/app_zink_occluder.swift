// A test-owned covering window. Only the explicit quiet-check runner starts it.
import AppKit

guard CommandLine.arguments.count == 5,
      let x = Double(CommandLine.arguments[1]),
      let y = Double(CommandLine.arguments[2]),
      let width = Double(CommandLine.arguments[3]),
      let height = Double(CommandLine.arguments[4]),
      width >= 64, height >= 64, let screen = NSScreen.screens.first else {
    fatalError("expected AX window x y width height")
}
let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
let frame = NSRect(x: x, y: screen.frame.maxY - y - height, width: width, height: height)
let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
window.title = "Limen owned occlusion control"
window.backgroundColor = .darkGray
window.isReleasedWhenClosed = false
// Cover the test app without taking its keyboard focus. An activating helper
// would invalidate a foreground-guarded run because of the harness itself.
window.level = .floating
window.ignoresMouseEvents = true
window.orderFrontRegardless()
print("owned_occluder_pid=\(ProcessInfo.processInfo.processIdentifier)")
print("frontmost_when_covered=\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1)")
DispatchQueue.main.asyncAfter(deadline: .now() + 4) {
    print("frontmost_before_uncover=\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1)")
    window.close()
    app.terminate(nil)
}
app.run()
