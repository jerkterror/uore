//! Verify the accepted multisig layout and authority namespace without a signer.
use anchor_lang::prelude::Pubkey;
use anchor_spl::token;
use uore_epoch::{
    client::pda, council_members, reserve_owner, upgrade_vault, REVIEW_SECONDS, SQUADS_V4,
};

// Borsh prefix of a Squads v4 multisig, followed by seven members.
fn council(threshold: u16, delay: u32) -> (Pubkey, Vec<u8>) {
    let create = Pubkey::new_unique();
    let (key, bump) =
        Pubkey::find_program_address(&[b"multisig", b"multisig", create.as_ref()], &SQUADS_V4);
    let mut data = vec![224, 116, 121, 186, 68, 161, 79, 236];
    data.extend(create.to_bytes());
    data.extend(Pubkey::default().to_bytes());
    data.extend(threshold.to_le_bytes());
    data.extend(delay.to_le_bytes());
    data.extend([0; 16]); // current and stale transaction index
    data.extend([0, bump]); // no rent collector
    data.extend(7u32.to_le_bytes());
    for _ in 0..7 {
        data.extend(Pubkey::new_unique().to_bytes());
        data.push(7); // initiate, vote, execute
    }
    (key, data)
}

#[test]
fn setup_checks_council_identity_permissions_and_review_period() {
    let (key, data) = council(5, REVIEW_SECONDS);
    let members = council_members(key, &data).unwrap();
    assert_eq!(members.len(), 7);
    assert!(!members.contains(&upgrade_vault(key)));
    assert!(council_members(Pubkey::new_unique(), &data).is_err());
    assert!(council_members(key, &data[..data.len() - 1]).is_err());
    for (threshold, delay) in [
        (4, REVIEW_SECONDS),
        (6, REVIEW_SECONDS),
        (5, REVIEW_SECONDS - 1),
    ] {
        let (key, invalid) = council(threshold, delay);
        assert!(council_members(key, &invalid).is_err());
    }
    let last = data.len() - 33;
    let mut duplicate = data.clone();
    duplicate[last..last + 32].copy_from_slice(members[0].as_ref());
    assert!(council_members(key, &duplicate).is_err());
    let mut limited = data;
    limited[last + 32] = 3;
    assert!(council_members(key, &limited).is_err());
}

#[test]
fn permanent_shares_use_the_token_programs_signing_namespace() {
    let mint = pda(&[b"mint"]);
    let seeds: &[&[u8]] = &[b"liquore-reserve-v1", mint.as_ref()];
    let expected = Pubkey::find_program_address(seeds, &token::ID).0;
    assert_eq!(reserve_owner(mint), expected);
    assert_ne!(expected, pda(seeds));
    assert_ne!(expected, pda(&[b"permanent_authority"]));
}
