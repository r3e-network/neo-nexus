use super::*;

#[test]
fn cancellation_releases_chat_and_logout_does_not_restore_it() -> Result<()> {
    let sessions = Conversations::default();
    let key = crate::snapshots::sha256_bytes(b"test-session");
    sessions.with(&key, |chat| {
        chat.busy = true;
        Ok(())
    })?;
    {
        let _cancelled = Reservation(&sessions, &key);
    }
    sessions.with(&key, |chat| {
        assert!(!chat.busy);
        chat.busy = true;
        Ok(())
    })?;
    {
        let _cancelled = Reservation(&sessions, &key);
        sessions.forget("test-session");
    }
    assert!(sessions.0.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn only_a_busy_conversation_is_reported_as_busy() {
    let (status, message) = submit_failure(anyhow::anyhow!("处理中"));
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert!(message.contains("助手忙"), "{message}");
    let (status, message) = submit_failure(anyhow::anyhow!("会话已满，请稍后重试。"));
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(message.contains("会话已满"), "{message}");
    let (status, message) = submit_failure(anyhow::anyhow!("助手暂时不可用。"));
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(message.contains("暂时不可用"), "{message}");
}
