use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub file: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details {
    pub os: String,
    pub sections: Vec<Section>,
}

impl Details {
    pub(super) fn read_device() -> Self {
        Self { os: os().split_whitespace().collect::<Vec<_>>().join(" "), sections: sections() }
    }
}

type Reader = (&'static str, &'static str, fn() -> String);

const READERS: [Reader; 7] = [
    ("网卡", "interfaces", interfaces),
    ("路由表", "routes", routes),
    ("DNS", "dns", dns),
    ("代理", "proxy", proxy),
    ("端口占用", "ports", ports),
    ("Wi-Fi", "wifi", wifi),
    ("hosts", "hosts", hosts),
];

impl Section {
    pub fn pending() -> Vec<Self> {
        READERS.map(|(title, file, _)| Self { title, file, text: String::new() }).to_vec()
    }
}

fn sections() -> Vec<Section> {
    std::thread::scope(|scope| {
        READERS
            .map(|(title, file, read)| (title, file, scope.spawn(read)))
            .into_iter()
            .map(|(title, file, reader)| Section { title, file, text: reader.join().expect("section reader").trim_end().to_owned() })
            .collect()
    })
}

pub(super) fn run(program: &str, args: &[&str]) -> String {
    let mut command = Command::new(program);
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    match command.output() {
        Ok(output) => decode(&[output.stdout, output.stderr].concat()).replace("\r\n", "\n"),
        Err(error) => format!("{program}: {error}\n"),
    }
}

#[cfg(target_os = "macos")]
use macos::*;
#[cfg(windows)]
use windows::*;

fn read_hosts(path: &std::path::Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).replace("\r\n", "\n"),
        Err(error) => format!("{}: {error}", path.display()),
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::run;

    pub fn decode(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    pub fn os() -> String {
        format!("macOS {} {}", run("/usr/bin/sw_vers", &["-productVersion"]), run("/usr/bin/sw_vers", &["-buildVersion"]))
    }

    pub fn interfaces() -> String {
        run("/sbin/ifconfig", &["-a"])
    }

    pub fn routes() -> String {
        run("/usr/sbin/netstat", &["-rn"])
    }

    pub fn dns() -> String {
        run("/usr/sbin/scutil", &["--dns"])
    }

    pub fn proxy() -> String {
        run("/usr/sbin/scutil", &["--proxy"])
    }

    pub fn ports() -> String {
        let output = run("/usr/sbin/netstat", &["-anv", "-p", "tcp"]);
        if !output.contains("LISTEN") {
            // macOS 27 hides the kernel's TCP socket list from ad-hoc signed apps and their children.
            return run("/usr/sbin/lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"]);
        }
        output.lines().filter(|line| line.starts_with("Proto") || line.contains("LISTEN")).collect::<Vec<_>>().join("\n")
    }

    pub fn wifi() -> String {
        run("/usr/sbin/system_profiler", &["SPAirPortDataType"])
    }

    pub fn hosts() -> String {
        super::read_hosts("/etc/hosts".as_ref())
    }
}

#[cfg(windows)]
mod windows {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};

    fn system32() -> PathBuf {
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("System32")
    }

    fn run(program: &str, args: &[&str]) -> String {
        super::run(&system32().join(program).to_string_lossy(), args)
    }

    // netsh writes UTF-8 on recent builds; the other tools write the OEM code page.
    pub fn decode(bytes: &[u8]) -> String {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return text.to_owned();
        }
        let length = bytes.len() as i32;
        // SAFETY: the input spans `length` bytes, and each output buffer holds as many units as its size argument says.
        unsafe {
            let size = MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), length, std::ptr::null_mut(), 0);
            let mut wide = vec![0u16; size.max(0) as usize];
            MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), size);
            String::from_utf16_lossy(&wide)
        }
    }

    pub fn os() -> String {
        run("cmd.exe", &["/c", "ver"])
    }

    pub fn interfaces() -> String {
        run("ipconfig.exe", &["/all"])
    }

    pub fn routes() -> String {
        run("route.exe", &["print"])
    }

    pub fn dns() -> String {
        ["ipv4", "ipv6"].map(|family| run("netsh.exe", &["interface", family, "show", "dnsservers"])).concat()
    }

    pub fn proxy() -> String {
        let settings = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
        run("reg.exe", &["query", settings]) + &run("netsh.exe", &["winhttp", "show", "proxy"])
    }

    pub fn ports() -> String {
        let tasks = run("tasklist.exe", &["/fo", "csv", "/nh"]);
        let names: HashMap<&str, &str> = tasks.lines().filter_map(|line| {
            let mut fields = line.trim_matches('"').split("\",\"");
            let name = fields.next()?;
            Some((fields.next()?, name))
        }).collect();
        run("netstat.exe", &["-ano", "-p", "tcp"])
            .lines()
            .filter(|line| line.contains("LISTENING"))
            .map(|line| match line.split_whitespace().last().and_then(|pid| names.get(pid)) {
                Some(name) => format!("{line}  {name}"),
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn wifi() -> String {
        run("netsh.exe", &["wlan", "show", "interfaces"])
    }

    pub fn hosts() -> String {
        super::read_hosts(&system32().join(r"drivers\etc\hosts"))
    }
}
