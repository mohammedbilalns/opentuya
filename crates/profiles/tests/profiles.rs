use tuya_domain::{ChannelId, ChannelKind, DisplayName};
use tuya_profiles::{
    CustomChannelProposal, ProfileChannelKind, ProfileError, ProfileRegistry,
    confirm_custom_mapping, inspect_profile, parse_profile,
};

const EIGHT_NODE_TOML: &str = r#"
version = 1
id = "aziot_8_syn"
name = "Synthetic Eight-Node"
product_matches = ["syn_product_8ch"]

[[channels]]
key = "ch_1"
name = "Switch 1"
kind = "switch"
lan_dp = 1
cloud_code = "switch_1"

[[channels]]
key = "ch_7"
name = "Switch 7"
kind = "switch"
lan_dp = 141

[[properties]]
name = "Timer 7"
data_type = "integer"
lan_dp = 7
optional = true
read_only = true
"#;

#[test]
fn parses_valid_profile_and_keeps_inspection_unverified() {
    let profile = parse_profile(EIGHT_NODE_TOML).expect("valid profile");
    let inspection = inspect_profile(&profile);
    assert_eq!(inspection.channels.len(), 2);
    assert_eq!(inspection.properties.len(), 1);
    assert!(
        inspection
            .channels
            .iter()
            .all(|ch| !ch.lan_verified && !ch.cloud_verified)
    );
    assert!(inspection.properties.iter().all(|prop| prop.read_only));
}

#[test]
fn rejects_duplicate_dps_unsupported_types_and_writable_properties() {
    let dup_dp = r#"
version = 1
id = "dup"
name = "Dup"
product_matches = ["p1"]
[[channels]]
key = "a"
name = "A"
kind = "switch"
lan_dp = 7
[[properties]]
name = "Timer"
data_type = "integer"
lan_dp = 7
"#;
    assert!(matches!(
        parse_profile(dup_dp),
        Err(ProfileError::DuplicateLanDp { dp: 7 })
    ));

    let bad_type = r#"
version = 1
id = "bad"
name = "Bad"
product_matches = ["p1"]
[[properties]]
name = "Blob"
data_type = "raw_binary"
lan_dp = 9
"#;
    assert!(matches!(
        parse_profile(bad_type),
        Err(ProfileError::Parse(_))
    ));

    let writable_prop = r#"
version = 1
id = "writable_prop"
name = "Writable Prop"
product_matches = ["p1"]
[[properties]]
name = "Timer"
data_type = "integer"
lan_dp = 7
read_only = false
"#;
    assert!(matches!(
        parse_profile(writable_prop),
        Err(ProfileError::WritableOptionalProperty(_))
    ));

    let wrong_version = EIGHT_NODE_TOML.replace("version = 1", "version = 2");
    assert!(matches!(
        parse_profile(&wrong_version),
        Err(ProfileError::UnsupportedVersion {
            found: 2,
            supported: 1
        })
    ));
}

#[test]
fn rejects_ambiguous_product_matches() {
    let mut registry = ProfileRegistry::new();
    registry
        .register(parse_profile(EIGHT_NODE_TOML).expect("p1"))
        .expect("register p1");
    let overlapping = EIGHT_NODE_TOML.replace("aziot_8_syn", "aziot_8_alt");
    registry
        .register(parse_profile(&overlapping).expect("p2"))
        .expect("register p2");

    assert!(matches!(
        registry.match_product("syn_product_8ch"),
        Err(ProfileError::AmbiguousMatch { .. })
    ));
    assert!(matches!(
        registry.match_product("missing"),
        Err(ProfileError::NoMatch { .. })
    ));
}

#[test]
fn requires_owner_confirmation_and_keeps_lan_cloud_verification_independent() {
    let proposals = [
        CustomChannelProposal {
            channel_id: ChannelId::new("ch_1").expect("id"),
            name: DisplayName::new("Hall Light").expect("name"),
            kind: ProfileChannelKind::Switch,
            lan_dp: Some(1),
            cloud_code: Some("switch_1".to_owned()),
            lan_verified: true,
            cloud_verified: false,
        },
        CustomChannelProposal {
            channel_id: ChannelId::new("ch_timer").expect("id"),
            name: DisplayName::new("Timer 7").expect("name"),
            kind: ProfileChannelKind::Unknown,
            lan_dp: Some(7),
            cloud_code: None,
            lan_verified: true,
            cloud_verified: false,
        },
    ];

    assert_eq!(
        confirm_custom_mapping(&proposals, false, true),
        Err(ProfileError::OwnerRequired)
    );
    assert_eq!(
        confirm_custom_mapping(&proposals, true, false),
        Err(ProfileError::ConfirmationRequired)
    );

    let confirmed = confirm_custom_mapping(&proposals, true, true).expect("confirmed");
    assert!(confirmed[0].is_lan_writable());
    assert!(!confirmed[0].is_cloud_writable());
    assert_eq!(confirmed[1].kind(), ChannelKind::Unknown);
    assert!(!confirmed[1].is_lan_writable());
}
