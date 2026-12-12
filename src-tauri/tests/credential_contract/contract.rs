// Each platform is simulated by an isolated fake backend, including on Linux CI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Linux,
    Windows,
}

mod adapter;
use adapter::Harness;

const PLATFORMS: [Platform; 3] = [Platform::Macos, Platform::Linux, Platform::Windows];

#[test]
fn platform_storage_layout_and_restore() {
    for platform in PLATFORMS {
        let mut store = Harness::new(platform);
        store.set("provider-a", Some("dummy-a")).unwrap();
        store.set("provider-b", Some("dummy-b")).unwrap();
        let expected = if matches!(platform, Platform::Windows) {
            2
        } else {
            1
        };
        assert_eq!(store.item_count(), expected);
        store.set("provider-a", Some("dummy-new")).unwrap();
        assert_eq!(store.item_count(), expected);
        store.restart();
        assert_eq!(
            store.get("provider-a").unwrap().as_deref(),
            Some("dummy-new")
        );
        assert_eq!(store.get("provider-b").unwrap().as_deref(), Some("dummy-b"));
    }
}

#[test]
fn application_and_storage_areas_remain_separate() {
    for platform in PLATFORMS {
        let mut store = Harness::new(platform);
        store.set("provider-a", Some("production-key")).unwrap();
        store.select_scope("development");
        assert_eq!(store.get("provider-a").unwrap(), None);
        store.set("provider-a", Some("development-key")).unwrap();
        store.select_scope("other-app");
        assert_eq!(store.get("provider-a").unwrap(), None);
        store.set("provider-a", Some("other-app-key")).unwrap();
        assert_eq!(store.item_count(), 3);
        store.select_scope("development");
        store.set("provider-a", None).unwrap();
        store.select_scope("production");
        assert_eq!(
            store.get("provider-a").unwrap().as_deref(),
            Some("production-key")
        );
        store.select_scope("other-app");
        assert_eq!(
            store.get("provider-a").unwrap().as_deref(),
            Some("other-app-key")
        );
    }
}

#[test]
fn individual_update_and_explicit_delete() {
    for platform in PLATFORMS {
        let mut store = Harness::new(platform);
        store.set("provider-a", Some("dummy-a")).unwrap();
        store.set("provider-b", Some("dummy-b")).unwrap();
        store.set("provider-a", Some("dummy-new")).unwrap();
        store.set("provider-b", None).unwrap();
        assert_eq!(store.get("provider-b").unwrap(), None);
        assert_eq!(
            store.get("provider-a").unwrap().as_deref(),
            Some("dummy-new")
        );
        assert_eq!(store.item_count(), 1);
        store.restart();
        assert_eq!(store.get("provider-b").unwrap(), None);
        store.set("provider-a", None).unwrap();
        assert_eq!(store.item_count(), 0);
    }
}

#[test]
fn unapproved_legacy_store_is_untouched() {
    for platform in PLATFORMS {
        let mut store = Harness::new_with_legacy_only(platform, "provider-a", "old-value");
        assert_eq!(store.legacy_accesses(), 0);
        assert_eq!(store.get("provider-a").unwrap(), None);
        assert_eq!(store.legacy_accesses(), 0);
        assert_eq!(store.item_count(), 1);

        store.set("provider-a", Some("new-value")).unwrap();
        assert_eq!(store.item_count(), 2);
        assert_eq!(
            store.get("provider-a").unwrap().as_deref(),
            Some("new-value")
        );
        store.set("provider-a", None).unwrap();
        assert_eq!(store.item_count(), 1);
        store.restart();
        assert_eq!(store.get("provider-a").unwrap(), None);
        assert_eq!(store.legacy_accesses(), 0);
        assert_eq!(store.item_count(), 1);
        assert_eq!(
            store.legacy_only_value("provider-a").as_deref(),
            Some("old-value")
        );
    }
}

#[test]
fn concurrent_new_versions_preserve_both_updates() {
    for platform in PLATFORMS {
        let mut store = Harness::new(platform);
        store.set("provider-a", Some("old-a")).unwrap();
        store.set("provider-b", Some("old-b")).unwrap();
        store.race_new_version_updates().unwrap();
        store.restart();
        assert_eq!(store.get("provider-a").unwrap().as_deref(), Some("new-a"));
        assert_eq!(store.get("provider-b").unwrap().as_deref(), Some("new-b"));
    }
}

#[test]
fn hidden_or_disabled_fields_are_preserved() {
    for platform in PLATFORMS {
        let mut store = Harness::new(platform);
        store.set("provider-a", Some("dummy-a")).unwrap();
        store.set("provider-b", Some("dummy-b")).unwrap();
        store.set_visible("provider-b", false);
        store.set_enabled("provider-b", false);
        store.set_selected("provider-b", false);
        store.restart();
        assert_eq!(store.get("provider-b").unwrap().as_deref(), Some("dummy-b"));
        assert_eq!(store.get("provider-a").unwrap().as_deref(), Some("dummy-a"));
    }
}

#[test]
fn unavailable_store_preserves_values() {
    for platform in PLATFORMS {
        let mut store = Harness::new(platform);
        store.set("provider-a", Some("dummy-a")).unwrap();
        store.set("provider-b", Some("dummy-b")).unwrap();
        store.set_unavailable(true);
        assert!(store.get("provider-a").is_err());
        assert!(
            store
                .resolve_for_operation("provider-a", "dummy-fallback")
                .is_err()
        );
        assert_eq!(store.fallback_uses(), 0);
        assert!(store.set("provider-a", None).is_err());
        assert!(store.run_local_operation().is_ok());
        store.set_unavailable(false);
        store.restart();
        assert_eq!(store.get("provider-a").unwrap().as_deref(), Some("dummy-a"));
        assert_eq!(store.get("provider-b").unwrap().as_deref(), Some("dummy-b"));
    }
}

#[test]
fn windows_oversize_preserves_existing_values() {
    let mut store = Harness::new(Platform::Windows);
    store.set("provider-a", Some("dummy-a")).unwrap();
    store.set("provider-b", Some("dummy-b")).unwrap();
    assert!(store.set("provider-b", Some(&"x".repeat(2561))).is_err());
    store.restart();
    assert_eq!(store.get("provider-a").unwrap().as_deref(), Some("dummy-a"));
    assert_eq!(store.get("provider-b").unwrap().as_deref(), Some("dummy-b"));
    assert_eq!(store.item_count(), 2);
}
