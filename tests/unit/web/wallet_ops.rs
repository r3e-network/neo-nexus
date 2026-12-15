use crate::wallet::wallet_file_unresolved_message;

#[test]
fn a_wallet_path_that_cannot_be_resolved_says_why() {
    let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "no such file");
    assert_eq!(
        wallet_file_unresolved_message("wallets/a.json", &missing),
        "wallet file not found: wallets/a.json"
    );
    let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
    let message = wallet_file_unresolved_message("wallets/a.json", &denied);
    assert!(
        message.contains("could not be read"),
        "a read failure was reported as a missing file: {message}"
    );
    assert!(
        message.contains("access denied"),
        "the refusal dropped what the system said: {message}"
    );
}
