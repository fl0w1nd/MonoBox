//! Drives the installed helperd as the GUI would, for development:
//!
//!     cargo run -p helper-api --example ctl -- status|watch|start <profile.json>|restart|stop|hold-proxy [--socket <path>]
//!
//! `hold-proxy` keeps the system proxy on until Ctrl-C (or until the process is killed).

use helper_api::proto::{self, StartRequest};
use tokio_stream::StreamExt;

fn print(status: &proto::Status) {
    let api = status.api.as_ref().map(|a| format!("127.0.0.1:{} secret={}", a.port, a.secret)).unwrap_or_default();
    println!(
        "{:?} gen={} pid={} core={} api={api} proxy_inbound={} error={:?}",
        status.state(),
        status.generation,
        status.pid,
        status.core_version,
        status.system_proxy_available,
        status.last_error
    );
    for rewrite in &status.rewrites {
        println!("  rewrite: {rewrite}");
    }
    if let Some(exit) = &status.last_exit {
        println!("  last exit: code={:?} signal={:?}\n{}", exit.code, exit.signal, exit.stderr_tail);
    }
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
        Some("start") => {
            let path = args.get(1).ok_or("start needs a profile path")?;
            let profile = tokio::fs::read_to_string(path).await?;
            print(&client.start(StartRequest { profile }).await?.into_inner());
        }
        Some("restart") => print(&client.restart(empty).await?.into_inner()),
        Some("stop") => print(&client.stop(empty).await?.into_inner()),
        Some("hold-proxy") => {
            let mut states = client.hold_system_proxy(empty).await?.into_inner();
            loop {
                tokio::select! {
                    state = states.next() => match state {
                        Some(state) => {
                            let state = state?;
                            println!("requested={} applied={:?} error={:?}", state.requested, state.applied, state.error);
                        }
                        None => break,
                    },
                    _ = tokio::signal::ctrl_c() => break,
                }
            }
        }
        _ => return Err("usage: ctl status|watch|start <profile.json>|restart|stop|hold-proxy [--socket <path>]".into()),
    }
    Ok(())
}
