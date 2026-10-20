// Prints SMAppService.statusForLegacyPlist for a LaunchDaemon plist: notRegistered,
// enabled, requiresApproval or notFound. Query only; registers nothing.
import Foundation
import ServiceManagement

guard CommandLine.arguments.count == 2 else {
    FileHandle.standardError.write("usage: legacy-status <plist>\n".data(using: .utf8)!)
    exit(2)
}
let status = SMAppService.statusForLegacyPlist(at: URL(fileURLWithPath: CommandLine.arguments[1]))
switch status {
case .notRegistered: print("notRegistered")
case .enabled: print("enabled")
case .requiresApproval: print("requiresApproval")
case .notFound: print("notFound")
@unknown default: print("unknown(\(status.rawValue))")
}
