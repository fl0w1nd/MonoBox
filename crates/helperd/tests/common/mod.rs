#![allow(dead_code)]

use std::net::TcpListener;
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use tokio_stream::StreamExt;

pub type Client = helper_api::HelperClient<tonic::transport::Channel>;

pub async fn connect(child: &mut tokio::process::Child, endpoint: std::path::PathBuf) -> Client {
    let ready = async {
        loop {
            if let Ok(client) = helper_api::connect(&endpoint).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        client = ready => client,
        status = child.wait() => panic!("helperd exited before accepting connections: {}", status.unwrap()),
        _ = tokio::time::sleep(Duration::from_secs(60)) => panic!("helperd did not listen on {}", endpoint.display()),
    }
}

pub async fn settled(client: &mut Client) -> proto::Status {
    // Answered once the actor has taken every command sent before it.
    client.get_working_directory(proto::Empty {}).await.unwrap();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    loop {
        let status = statuses.next().await.unwrap().unwrap();
        if matches!(status.state(), CoreState::Running | CoreState::Stopped | CoreState::Failed) {
            return status;
        }
    }
}

pub async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
