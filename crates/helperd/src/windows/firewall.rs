use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use helper_api::windows::system_dir;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const RULE: &str = "MonoBox Core";

pub fn allow(core: &Path) -> Result<(), String> {
    let [name, program] = filter(core);
    let rule = ["action=allow", "enable=yes", "profile=private,domain"];
    if netsh(&[&["set", "rule", &name, "dir=in", &program, "new"][..], &rule].concat()).is_ok() {
        return Ok(());
    }
    netsh(&[&["add", "rule", &name, "dir=in", &program][..], &rule].concat())
}

pub fn remove(core: &Path) -> Result<(), String> {
    let [name, program] = filter(core);
    netsh(&["delete", "rule", &name, "dir=in", &program])
}

fn filter(core: &Path) -> [String; 2] {
    [format!("name=\"{RULE}\""), format!("program=\"{}\"", core.display())]
}

fn netsh(args: &[&str]) -> Result<(), String> {
    let netsh = system_dir().map_err(|e| format!("failed to read the system directory: {e}"))?.join("netsh.exe");
    let mut command = Command::new(&netsh);
    command.args(["advfirewall", "firewall"]).creation_flags(CREATE_NO_WINDOW);
    // netsh uses literal quotes around values in its `key="value"` arguments.
    for arg in args {
        command.raw_arg(arg);
    }
    let output = command.output().map_err(|e| format!("failed to run {}: {e}", netsh.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Err(format!("netsh advfirewall firewall {} exited with {}: {}", args.join(" "), output.status, text.trim()))
}
