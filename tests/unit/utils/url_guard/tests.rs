use super::*;

fn parsed(value: &str) -> Url {
    Url::parse(value).expect("test URL")
}

#[test]
fn a_url_with_a_user_or_a_password_is_refused() {
    for value in [
        "https://user@host/chain.acc",
        "https://user:token@host/chain.acc",
        "https://:token@host/chain.acc",
    ] {
        let url = parsed(value);
        assert!(carries_credentials(&url), "{value}");
        let refusal = ensure_no_credentials(&url, "snapshot download URL");
        assert!(refusal.is_err(), "{value}");
        assert!(
            refusal
                .expect_err("refused above")
                .to_string()
                .contains("must not include credentials"),
            "{value}"
        );
    }
}

/// A presigned object-storage URL is the ordinary way to publish a snapshot.
/// Refusing it would remove the feature rather than protect it, so a query
/// string is not a credential here.
#[test]
fn a_presigned_query_string_is_not_a_credential() {
    let url = parsed("https://host/chain.acc?X-Amz-Signature=abc&X-Amz-Credential=def");
    assert!(!carries_credentials(&url));
    assert!(ensure_no_credentials(&url, "snapshot download URL").is_ok());
}

#[test]
fn a_plain_url_is_accepted() {
    let url = parsed("https://snapshots.example.com/neo-go-testnet.acc");
    assert!(!carries_credentials(&url));
    assert!(ensure_no_credentials(&url, "snapshot download URL").is_ok());
}
