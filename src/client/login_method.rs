use super::LoginConfigHandler;

#[derive(Default, PartialEq, Eq)]
pub(super) enum LoginMethod {
    #[default]
    Automatic,
    RequestApproval,
}

impl LoginConfigHandler {
    pub(crate) fn set_login_method(&mut self, method: &str) -> bool {
        self.login_method = match method {
            "request-approval" => LoginMethod::RequestApproval,
            _ => return false,
        };
        true
    }

    pub(crate) fn skips_saved_password(&self) -> bool {
        self.login_method != LoginMethod::Automatic
    }

    pub(crate) fn get_login_method(&self) -> &'static str {
        match self.login_method {
            LoginMethod::Automatic => "",
            LoginMethod::RequestApproval => "request-approval",
        }
    }
}

#[cfg(all(test, feature = "flutter"))]
mod tests {
    use crate::{
        client::{self, Data, Interface},
        flutter::FlutterHandler,
        ui_session_interface::Session,
    };
    use base::message_proto::{Hash, Message, PeerInfo, TestDelay, WindowsSession};
    use hbb_common::{
        config::PeerConfig, protobuf::Message as _, rendezvous_proto::ConnType, tcp::FramedStream,
        tokio, Stream,
    };
    use std::sync::{Arc, Mutex, RwLock};

    async fn connection() -> (Stream, Stream) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (socket, addr) = listener.accept().await.unwrap();
        (
            Stream::Tcp(FramedStream::from(client, listener.local_addr().unwrap())),
            Stream::Tcp(FramedStream::from(socket, addr)),
        )
    }

    async fn received_password(peer: &mut Stream) -> Vec<u8> {
        let bytes = peer.next_timeout(3000).await.unwrap().unwrap();
        Message::parse_from_bytes(&bytes)
            .unwrap()
            .login_request()
            .password
            .to_vec()
    }

    #[test]
    fn session_creation_initializes_login_method() {
        let remote_id = hbb_common::config::LocalConfig::get_remote_id();
        for method in ["", "request-approval"] {
            let session_id = uuid::Uuid::new_v4();
            let result = crate::flutter_ffi::session_add_sync(
                session_id,
                format!("login-method-init-{}", session_id),
                false,
                false,
                false,
                false,
                false,
                String::new(),
                false,
                String::new(),
                false,
                None,
                method.to_owned(),
            );
            let monitor_session_id = uuid::Uuid::new_v4();
            let monitor_result = crate::flutter_ffi::session_add_existed_sync(
                format!("login-method-init-{}", session_id),
                monitor_session_id,
                vec![0],
                false,
            );
            let methods = [session_id, monitor_session_id].map(|id| {
                crate::flutter_ffi::session_get_common_sync(
                    id,
                    "login_method".to_owned(),
                    String::new(),
                )
                .0
            });
            crate::flutter::sessions::remove_session_by_session_id(&monitor_session_id);
            let session = crate::flutter::sessions::remove_session_by_session_id(&session_id);
            hbb_common::config::LocalConfig::set_remote_id(&remote_id);
            assert!(result.0.is_empty(), "{}", result.0);
            assert!(monitor_result.0.is_empty(), "{}", monitor_result.0);
            assert_eq!(methods, [Some(method.to_owned()), Some(method.to_owned())]);
            let session = session.unwrap();
            let request = session
                .lc
                .read()
                .unwrap()
                .create_login_msg(String::new(), String::new(), vec![1; 32]);
            assert_eq!(
                request.login_request().password.is_empty(),
                method == "request-approval"
            );
        }
    }

    #[tokio::test]
    async fn configured_passwords_are_skipped_only_for_the_selected_connection() {
        for conn_type in [
            ConnType::DEFAULT_CONN,
            ConnType::FILE_TRANSFER,
            ConnType::VIEW_CAMERA,
            ConnType::PORT_FORWARD,
            ConnType::RDP,
            ConnType::TERMINAL,
        ] {
            for skip in [false, true] {
                let session = Session::<FlutterHandler>::default();
                {
                    let mut lc = session.lc.write().unwrap();
                    lc.id = format!("skip-saved-password-test-{}", uuid::Uuid::new_v4());
                    lc.conn_type = conn_type;
                    lc.config.password = vec![1; 32];
                    lc.password = vec![2; 32];
                    lc.shared_password = Some("shared password".into());
                    let token = lc.get_conn_token();
                    if skip {
                        assert!(lc.set_login_method("request-approval"));
                    }
                    assert_eq!(lc.get_conn_token(), token);
                    let request = lc.create_login_msg(String::new(), String::new(), vec![4; 32]);
                    assert_eq!(request.login_request().password.is_empty(), skip);
                }
                let (mut stream, mut peer) = connection().await;
                assert!(
                    client::handle_hash(
                        session.lc.clone(),
                        "preset password",
                        Hash {
                            salt: "salt".into(),
                            challenge: "challenge".into(),
                            ..Default::default()
                        },
                        &session,
                        &mut Default::default(),
                        &mut stream,
                    )
                    .await
                );
                let password = received_password(&mut peer).await;
                assert_eq!(password.is_empty(), skip);
            }
        }
    }

    #[tokio::test]
    async fn admin_terminal_waits_for_os_credentials_before_requesting_approval() {
        let session = Session::<FlutterHandler>::default();
        {
            let mut lc = session.lc.write().unwrap();
            lc.conn_type = ConnType::TERMINAL;
            lc.is_terminal_admin = true;
            assert!(lc.set_login_method("request-approval"));
        }
        let (mut stream, mut peer) = connection().await;
        let mut trust = Default::default();
        assert!(
            client::handle_hash(
                session.lc.clone(),
                "preset password",
                Hash::default(),
                &session,
                &mut trust,
                &mut stream,
            )
            .await
        );
        assert!(peer.next_timeout(50).await.is_none());
        client::handle_login_from_ui(
            session.lc.clone(),
            "administrator".into(),
            "os password".into(),
            String::new(),
            false,
            &mut trust,
            &mut stream,
        )
        .await
        .unwrap();
        let bytes = peer.next_timeout(3000).await.unwrap().unwrap();
        let message = Message::parse_from_bytes(&bytes).unwrap();
        let login = message.login_request();
        assert!(login.password.is_empty());
        assert_eq!(login.os_login.username, "administrator");
        assert_eq!(login.os_login.password, "os password");
    }

    #[test]
    fn request_approval_does_not_save_personal_ab_password() {
        for request_approval in [false, true] {
            let mut lc = client::LoginConfigHandler::default();
            lc.id = format!("request-approval-ab-password-test-{}", uuid::Uuid::new_v4());
            lc.password = vec![3; 32];
            lc.password_source = client::PasswordSource::PersonalAb(lc.password.clone());
            if request_approval {
                assert!(lc.set_login_method("request-approval"));
            }
            lc.handle_peer_info(&PeerInfo::default());
            let saved = PeerConfig::load(&lc.id).password;
            PeerConfig::remove(&lc.id);
            assert_eq!(
                saved,
                if request_approval {
                    Vec::new()
                } else {
                    lc.password
                }
            );
        }
    }

    #[tokio::test]
    async fn request_approval_preserves_saved_password() {
        let (mut stream, mut peer) = connection().await;
        let id = format!("skip-saved-password-test-{}", uuid::Uuid::new_v4());
        let mut config = PeerConfig::default();
        config.password = vec![3; 32];
        config.store(&id);
        let session = Session::<FlutterHandler>::default();
        {
            let mut lc = session.lc.write().unwrap();
            lc.initialize(
                id.clone(),
                ConnType::DEFAULT_CONN,
                None,
                false,
                None,
                None,
                None,
                "",
            );
            assert!(!lc.set_login_method("password"));
            assert!(lc.set_login_method("request-approval"));
        }
        assert!(
            client::handle_hash(
                session.lc.clone(),
                "",
                Hash::default(),
                &session,
                &mut Default::default(),
                &mut stream,
            )
            .await
        );
        let first = received_password(&mut peer).await;
        assert!(first.is_empty());
        session
            .lc
            .write()
            .unwrap()
            .handle_peer_info(&PeerInfo::default());
        let saved = PeerConfig::load(&id).password;
        PeerConfig::remove(&id);
        assert_eq!(saved, config.password);
    }

    /// An `Interface` that records the type of every dialog it is asked to show, so a test can
    /// tell a login that prompts for a password from one that does not.
    #[derive(Clone, Default)]
    struct DialogRecorder {
        lc: Arc<RwLock<client::LoginConfigHandler>>,
        dialogs: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl Interface for DialogRecorder {
        fn send(&self, _data: Data) {}

        fn msgbox(&self, msgtype: &str, _title: &str, _text: &str, _link: &str) {
            self.dialogs.lock().unwrap().push(msgtype.to_owned());
        }

        fn handle_login_error(&self, _err: &str) -> bool {
            false
        }

        fn handle_peer_info(&self, _pi: PeerInfo) {}

        fn set_multiple_windows_session(&self, _sessions: Vec<WindowsSession>) {}

        async fn handle_hash(
            &self,
            _pass: &str,
            hash: Hash,
            trust: &mut crate::trusted_devices::client::Session,
            peer: &mut Stream,
        ) -> bool {
            client::handle_hash(self.get_lch(), "", hash, self, trust, peer).await
        }

        async fn handle_login_from_ui(
            &self,
            _os_username: String,
            _os_password: String,
            _password: String,
            _remember: bool,
            _trust: &mut crate::trusted_devices::client::Session,
            _peer: &mut Stream,
        ) {
        }

        async fn handle_test_delay(&self, _t: TestDelay, _peer: &mut Stream) {}

        fn get_lch(&self) -> Arc<RwLock<client::LoginConfigHandler>> {
            self.lc.clone()
        }
    }

    #[tokio::test]
    async fn a_session_opened_from_another_one_logs_in_without_prompting() {
        let mut parent = client::LoginConfigHandler::default();
        parent.session_id = 42;
        // A session the user accepted by click has no password, and still has an id to hand on.
        let token = parent.get_conn_token().expect("a session without a password has a token");

        for (conn_type, conn_token) in [
            (ConnType::FILE_TRANSFER, None),
            (ConnType::DEFAULT_CONN, None),
            (ConnType::FILE_TRANSFER, Some(token.clone())),
            (ConnType::TERMINAL, Some(token)),
        ] {
            let joined = conn_token.is_some();
            let mut login = client::LoginConfigHandler::default();
            login.initialize(
                "joined-session-test".into(),
                conn_type,
                None,
                false,
                None,
                None,
                conn_token,
                "",
            );
            let ui = DialogRecorder {
                lc: Arc::new(RwLock::new(login)),
                dialogs: Default::default(),
            };
            let (mut stream, mut peer) = connection().await;
            assert!(ui.handle_hash("", Hash::default(), &mut Default::default(), &mut stream).await);
            let bytes = peer.next_timeout(3000).await.unwrap().unwrap();
            let request = Message::parse_from_bytes(&bytes).unwrap();
            let login = request.login_request();
            assert!(login.password.is_empty(), "{conn_type:?}");
            if joined {
                // The remote side knows the joined session as part of the one it accepted.
                assert_eq!(login.session_id, parent.session_id, "{conn_type:?}");
            }
            let prompted = ui
                .dialogs
                .lock()
                .unwrap()
                .contains(&"input-password".to_owned());
            assert_eq!(prompted, !joined, "{conn_type:?}");
        }
    }
}
