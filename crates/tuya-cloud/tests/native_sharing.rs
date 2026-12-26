use tuya_cloud::{
    AccountKey, AccountTokenRegistry, AccountTokens, CapabilityStatus, CapabilityTable,
    CloudCapability, CloudError, MembershipDomain, NativeMemberRecord, NativeSectionMode,
    NativeSharingProvider, disconnect_cloud_account, explain_native_denial,
    invite_native_member_with_readback, native_section_mode, remove_native_member_with_readback,
    update_native_role_with_readback,
};

#[derive(Default)]
struct FakeNativeProvider {
    members: Vec<NativeMemberRecord>,
    regional_block: bool,
}

impl NativeSharingProvider for FakeNativeProvider {
    fn list_members(
        &mut self,
        _account: &AccountKey,
        _upstream_home_id: &str,
    ) -> Result<Vec<NativeMemberRecord>, CloudError> {
        Ok(self.members.clone())
    }

    fn invite_member(
        &mut self,
        _account: &AccountKey,
        _upstream_home_id: &str,
        account_schema_id: &str,
        role: &str,
    ) -> Result<(), CloudError> {
        if self.regional_block {
            return Err(CloudError::RegionalRestriction(
                "IN to AE denied".to_owned(),
            ));
        }
        self.members.push(NativeMemberRecord {
            upstream_member_id: account_schema_id.to_owned(),
            display_name: "Family Member".to_owned(),
            role: role.to_owned(),
        });
        Ok(())
    }

    fn update_member_role(
        &mut self,
        _account: &AccountKey,
        _upstream_home_id: &str,
        member_id: &str,
        role: &str,
    ) -> Result<(), CloudError> {
        if let Some(m) = self
            .members
            .iter_mut()
            .find(|m| m.upstream_member_id == member_id)
        {
            m.role = role.to_owned();
        }
        Ok(())
    }

    fn remove_member(
        &mut self,
        _account: &AccountKey,
        _upstream_home_id: &str,
        member_id: &str,
    ) -> Result<(), CloudError> {
        self.members.retain(|m| m.upstream_member_id != member_id);
        Ok(())
    }
}

#[test]
fn separates_domains_gates_mutations_reads_back_and_isolates_disconnect() {
    assert_ne!(
        MembershipDomain::HouseholdLocal.invite_action_label(),
        MembershipDomain::SmartLifeNative.invite_action_label()
    );

    let key_in = AccountKey {
        provider: "tuya".to_owned(),
        region: "in".to_owned(),
        upstream_uid: "u1".to_owned(),
    };
    let key_ae = AccountKey {
        provider: "tuya".to_owned(),
        region: "ae".to_owned(),
        upstream_uid: "u2".to_owned(),
    };
    let mut caps = CapabilityTable::default();
    assert!(matches!(
        native_section_mode(&caps),
        NativeSectionMode::ReadOnly { .. }
    ));

    let mut provider = FakeNativeProvider::default();
    let denied =
        invite_native_member_with_readback(&mut provider, &caps, &key_in, "uh1", "m1", "member")
            .expect_err("must be gated off");
    assert!(explain_native_denial(&denied).contains("were not created automatically"));

    // Enable invite only; edit and remove stay disabled independently.
    caps.set(CloudCapability::AddMember, CapabilityStatus::Supported);
    let after_invite =
        invite_native_member_with_readback(&mut provider, &caps, &key_in, "uh1", "m1", "member")
            .expect("invite + readback");
    assert_eq!(after_invite.len(), 1);
    assert!(
        update_native_role_with_readback(&mut provider, &caps, &key_in, "uh1", "m1", "admin")
            .is_err()
    );

    caps.set(CloudCapability::EditMember, CapabilityStatus::Supported);
    let after_edit =
        update_native_role_with_readback(&mut provider, &caps, &key_in, "uh1", "m1", "admin")
            .expect("edit + readback");
    assert_eq!(after_edit[0].role, "admin");

    caps.set(CloudCapability::RemoveMember, CapabilityStatus::Supported);
    let after_remove =
        remove_native_member_with_readback(&mut provider, &caps, &key_in, "uh1", "m1")
            .expect("remove + readback");
    assert!(after_remove.is_empty());

    // Regional denial explanation preserves local permissions.
    provider.regional_block = true;
    let reg_err =
        invite_native_member_with_readback(&mut provider, &caps, &key_in, "uh1", "m2", "member")
            .expect_err("regional block");
    assert!(
        explain_native_denial(&reg_err).contains("local household permissions remain unchanged")
    );

    // Disconnect removes only one account's credentials.
    let reg = AccountTokenRegistry::default();
    reg.put(
        key_in.clone(),
        AccountTokens::new("tok_in".to_owned(), 1, 9_000),
    );
    reg.put(
        key_ae.clone(),
        AccountTokens::new("tok_ae".to_owned(), 1, 9_000),
    );
    assert!(disconnect_cloud_account(&reg, &key_in));
    assert!(reg.get(&key_in).is_none());
    assert!(reg.get(&key_ae).is_some());
}
