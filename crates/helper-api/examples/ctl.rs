//! Drives the installed helperd as the GUI would, for development. `start` holds a GUI session,
//! without which helperd starts no core, prints the status once the core settles and stays until
//! interrupted; the session closing stops the core. `stop` stops it from another terminal:
//!
//!     cargo run -p helper-api --example ctl -- status|watch|start <profile.json> proxy|tun|both [<proxy port>]|stop|watch-proxy [--helper-endpoint <path>]

use helper_api::proto::{self, StartRequest};
use tokio_stream::StreamExt;

fn print(status: &proto::Status) {
    let api = status.api.as_ref().map(|a| format!("127.0.0.1:{} secret={}", a.port, a.secret)).unwrap_or_default();
    println!(
        "{:?} invocation_id={} pid={} core={} api={api} proxy_port={} error={:?} unavailable_ports={:?}",
        status.state(),
        status.invocation_id,
        status.pid,
        status.core_version,
        status.overrides.as_ref().map_or(0, |o| o.proxy_port),
        status.last_error,
        status.unavailable_ports
    );
    if let Some(exit) = &status.last_exit {
        println!("  last exit: code={:?} signal={:?}\n{}", exit.code, exit.signal, exit.process_output_excerpt);
    }
}

fn print_proxy(state: &proto::SystemProxyState) {
    println!("settled={} applied={:?}", state.settled, state.applied);
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let helper_endpoint = match args.iter().position(|a| a == "--helper-endpoint") {
        Some(i) => {
            let path = args.remove(i + 1);
            args.remove(i);
            path
        }
        None => helper_api::ENDPOINT.into(),
    };
    let mut client = helper_api::connect(helper_endpoint).await?;
    let empty = proto::Empty {};
    match args.first().map(String::as_str) {
        Some("status") => {
            let info = client.get_info(empty).await?.into_inner();
            println!("helperd pid {}", info.pid);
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
            let (system_proxy, tun) = switches(args.get(2))?;
            let proxy_port = args.get(3).map(|p| p.parse()).transpose()?.unwrap_or(0);
            let overrides = proto::Overrides { proxy_port, ..Default::default() };
            let request = StartRequest { config_json: profile, overrides: Some(overrides), profile_id: path.clone(), tun, system_proxy };
            let _session = client.open_gui_session(proto::Empty {}).await?.into_inner();
            let mut statuses = client.watch_status(proto::Empty {}).await?.into_inner();
            let before = statuses.next().await.ok_or("no status")??.invocation_id;
            client.start_core(request).await?;
            loop {
                let status = statuses.next().await.ok_or("helperd ended the status stream before the core settled")??;
                let settled = match status.state() {
                    proto::CoreState::Running => status.invocation_id > before,
                    proto::CoreState::Failed => true,
                    _ => false,
                };
                if settled {
                    print(&status);
                    break;
                }
            }
            std::future::pending::<()>().await;
        }
        Some("stop") => {
            let reply = client.stop_core(empty).await?.into_inner();
            for not_restored in reply.not_restored {
                println!("not restored: {:?} {}", not_restored.setting(), not_restored.error);
            }
        }
        Some("watch-proxy") => {
            let mut states = client.watch_system_proxy(empty).await?.into_inner();
            while let Some(state) = states.next().await {
                print_proxy(&state?);
            }
        }
        _ => return Err("usage: ctl status|watch|start <profile.json> proxy|tun|both [<proxy port>]|stop|watch-proxy [--helper-endpoint <path>]".into()),
    }
    Ok(())
}

fn switches(arg: Option<&String>) -> Result<(bool, bool), Box<dyn std::error::Error>> {
    Ok(match arg.map(String::as_str) {
        Some("proxy") => (true, false),
        Some("tun") => (false, true),
        Some("both") => (true, true),
        _ => return Err("needs proxy, tun or both".into()),
    })
}
