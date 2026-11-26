// drive x y mode seconds — continuous input at 120Hz at a point.
// mode: pan (shift+scroll, circles around) | zoom (scroll in/out sweeps)
import Foundation
import CoreGraphics
let a = CommandLine.arguments
let p = CGPoint(x: Double(a[1])!, y: Double(a[2])!)
let mode = a[3]; let secs = Double(a[4])!
CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
let start = Date(); var i = 0
while Date().timeIntervalSince(start) < secs {
  let t = Date().timeIntervalSince(start)
  var dx: Int32 = 0, dy: Int32 = 0
  var flags: CGEventFlags = []
  if mode == "pan" { dx = Int32(14*cos(t*2.0)); dy = Int32(14*sin(t*2.0)); flags = .maskShift }
  else { dy = (Int(t/1.5) % 2 == 0) ? -2 : 2 }
  if let e = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) {
    e.location = p; e.flags = flags; e.post(tap: .cghidEventTap)
  }
  i += 1
  usleep(8333)
}
