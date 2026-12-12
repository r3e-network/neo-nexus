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
