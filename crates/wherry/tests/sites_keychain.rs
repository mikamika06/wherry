use wherry_app::sites::{KeyringSecretStore, SecretStore, new_site_id};

#[test]
#[ignore = "touches the real system keychain; run once by hand with --ignored"]
fn keychain_round_trip_under_test_service() {
    let store = KeyringSecretStore::new("Wherry-test");
    let account = format!("smoke-{}", new_site_id());
    let secret = "wherry smoke test, not a real password";
    store.set(&account, secret).expect("set");
    let read = store.get(&account).expect("get");
    let deleted = store.delete(&account);
    let after = store.get(&account).expect("get after delete");
    assert_eq!(read.as_deref(), Some(secret));
    deleted.expect("delete");
    assert_eq!(after, None);
    store.delete(&account).expect("deleting a missing item is fine");
}
