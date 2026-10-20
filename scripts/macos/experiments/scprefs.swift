// Minimal SCPreferences writer, the way helperd will touch proxy settings.
//   scprefs noop <serviceID>                  write the service's Proxies back unchanged
//   scprefs set <serviceID> <proxies.json>    replace the service's Proxies dictionary exactly
// Prints "ok" or the failing call with SCError on stderr (exit 1).
import Foundation
import SystemConfiguration

func fail(_ what: String) -> Never {
    let message = "\(what): \(String(cString: SCErrorString(SCError()))) (\(SCError()))\n"
    FileHandle.standardError.write(message.data(using: .utf8)!)
    exit(1)
}

let args = CommandLine.arguments
guard args.count >= 3, ["noop", "set"].contains(args[1]), args[1] != "set" || args.count >= 4 else {
    FileHandle.standardError.write("usage: scprefs noop <serviceID> | set <serviceID> <proxies.json>\n".data(using: .utf8)!)
    exit(2)
}

guard let prefs = SCPreferencesCreate(nil, "gpuibox-exp" as CFString, nil) else { fail("SCPreferencesCreate") }
guard SCPreferencesLock(prefs, true) else { fail("SCPreferencesLock") }
defer { SCPreferencesUnlock(prefs) }

let path = "/NetworkServices/\(args[2])/Proxies" as CFString
let value: CFDictionary
if args[1] == "noop" {
    guard let current = SCPreferencesPathGetValue(prefs, path) else { fail("SCPreferencesPathGetValue") }
    value = current
} else {
    let data = try Data(contentsOf: URL(fileURLWithPath: args[3]))
    value = try JSONSerialization.jsonObject(with: data) as! NSDictionary
}
guard SCPreferencesPathSetValue(prefs, path, value) else { fail("SCPreferencesPathSetValue") }
guard SCPreferencesCommitChanges(prefs) else { fail("SCPreferencesCommitChanges") }
guard SCPreferencesApplyChanges(prefs) else { fail("SCPreferencesApplyChanges") }
print("ok")
