//! Drives the installed helperd as the GUI would, for development:
//!
//!     cargo run -p helper-api --example ctl -- status|watch|apply <profile.json> proxy|tun|both [<proxy port>]|switch proxy|tun|both|off|watch-proxy [--socket <path>]

use helper_api::proto::{self, ApplyRequest, Switches};
use tokio_stream::StreamExt;

fn print(status: &proto::Status) {
    let api = status.api.as_ref().map(|a| format!("127.0.0.1:{} secret={}", a.port, a.secret)).unwrap_or_default();
    println!(
        "{:?} switches={:?} gen={} pid={} core={} api={api} proxy_port={} error={:?}",
        status.state(),
        status.switches.unwrap_or_default(),
        status.generation,
        status.pid,
        status.core_version,
        status.overrides.as_ref().map_or(0, |o| o.proxy_port),
        status.last_error
    );
    for rewrite in &status.rewrites {
        println!("  rewrite: {rewrite}");
    }
    if let Some(exit) = &status.last_exit {
        println!("  last exit: code={:?} signal={:?}\n{}", exit.code, exit.signal, exit.stderr_tail);
    }
}

fn print_proxy(state: &proto::SystemProxyState) {
    println!("settled={} applied={:?} error={:?}", state.settled, state.applied, state.error);
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let socket = match args.iter().position(|a| a == "--socket") {
        Some(i) => {
            let path = args.remove(i + 1);
            args.remove(i);
            path
        }
        None => helper_api::SOCKET_PATH.into(),
    };
    let mut client = helper_api::connect(socket).await?;
    let empty = proto::Empty {};
    match args.first().map(String::as_str) {
        Some("status") => {
            let info = client.get_info(empty).await?.into_inner();
            println!("helperd {} pid {}", info.version, info.pid);
            let status = client.watch_status(proto::Empty {}).await?.into_inner().next().await.ok_or("no status")??;
            print(&status);
        }
        Some("watch") => {
            let mut statuses = client.watch_status(empty).await?.into_inner();
            while let Some(status) = statuses.next().await {
                print(&status?);
            }
        }
        Some("apply") => {
            let path = args.get(1).ok_or("apply needs a profile path")?;
            let profile = tokio::fs::read_to_string(path).await?;
            let switches = switches(args.get(2))?;
            let proxy_port = args.get(3).map(|p| p.parse()).transpose()?.unwrap_or(0);
            let overrides = proto::Overrides { proxy_port, ..Default::default() };
            let request = ApplyRequest { switches: Some(switches), profile: Some(profile), overrides: Some(overrides) };
            print(&client.apply(request).await?.into_inner());
        }
        Some("switch") => {
            let request = ApplyRequest { switches: Some(switches(args.get(1))?), ..Default::default() };
            print(&client.apply(request).await?.into_inner());
        }
        Some("off") => print(&client.apply(ApplyRequest::default()).await?.into_inner()),
        Some("watch-proxy") => {
            let mut states = client.watch_system_proxy(empty).await?.into_inner();
            while let Some(state) = states.next().await {
                print_proxy(&state?);
            }
        }
        _ => return Err("usage: ctl status|watch|apply <profile.json> proxy|tun|both [<proxy port>]|switch proxy|tun|both|off|watch-proxy [--socket <path>]".into()),
    }
    Ok(())
}

fn switches(arg: Option<&String>) -> Result<Switches, Box<dyn std::error::Error>> {
    Ok(match arg.map(String::as_str) {
        Some("proxy") => Switches { system_proxy: true, tun: false },
        Some("tun") => Switches { system_proxy: false, tun: true },
        Some("both") => Switches { system_proxy: true, tun: true },
        _ => return Err("needs proxy, tun or both".into()),
    })
}
