use super::*;

#[tokio::test]
async fn ipc_pause_resume_and_stop_report_the_crux_state() {
    let directory = tempfile::Builder::new().prefix("cx-").tempdir().unwrap();
    let config = directory.path();
    let endpoint = ipc::Server::bind(config).unwrap();
    let core = Core::<Application>::new();
    let server = async {
        for _ in 0..7 {
            let client = endpoint.listener.accept().await.unwrap();
            let (request, channel) = endpoint.read(client).await.unwrap();
            let reply = control(&core, request, 0, config, |peer| *peer == [42; 32]).unwrap();
            ipc::reply(channel, reply).await.unwrap();
        }
    };
    let client = async {
        use ipc::{Command::*, Reply};
        for (request, expected) in [
            (Status, false),
            (Pause, true),
            (Status, true),
            (Resume, false),
            (Status, false),
        ] {
            assert_eq!(
                ipc::call(config, request).await.unwrap(),
                Reply::Status {
                    paused: expected,
                    configured: 0,
                    connected: 0
                }
            );
        }
        assert_eq!(
            ipc::call(config, PeerStatus([42; 32])).await.unwrap(),
            Reply::PeerStatus { online: true },
        );
        assert_eq!(ipc::call(config, Stop).await.unwrap(), Reply::Stopped);
    };
    tokio::join!(server, client);
}
