// The windows on screen, frontmost first, for "what the user sees". Reads only.
import AppKit
import Metal
let rows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
let found: [[String: Any]] = rows.compactMap { row in
    guard let owner = row[kCGWindowOwnerName as String] as? String, let bounds = row[kCGWindowBounds as String] as? [String: Any],
        (row[kCGWindowAlpha as String] as? Double ?? 0) > 0 else { return nil }
    return ["owner": owner, "pid": row[kCGWindowOwnerPID as String] ?? 0, "layer": row[kCGWindowLayer as String] ?? 0,
        "title": row[kCGWindowName as String] ?? "", "width": bounds["Width"] ?? 0, "height": bounds["Height"] ?? 0]
}
let devices = MTLCopyAllDevices().map { $0.name }
print(String(data: try! JSONSerialization.data(withJSONObject: ["windows": found, "metal": devices], options: [.sortedKeys]), encoding: .utf8)!)
