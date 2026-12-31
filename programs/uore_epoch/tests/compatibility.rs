//! Read-only compatibility check for the ordered accounts in scripts/check-native.sh.
//! Deployment slots and executable digests are independent checks.
use anchor_spl::token::spl_token;
use base64::{engine::general_purpose::STANDARD, Engine};
use solana_program::{hash::hash, program_pack::Pack, pubkey, pubkey::Pubkey};
use std::fmt::Write;
use uore_epoch::{program_data, CONFIG_HASH, ENTROPY, ENTROPY_SLOT, LOADER, ORE_SLOT};

#[test]
#[ignore = "requires scripts/check-native.sh"]
fn verified_native_snapshot() {
    let raw = std::fs::read(std::env::var("FORK_JSON").unwrap()).unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let result = &snapshot["result"];
    println!("native snapshot slot {}", result["context"]["slot"]);
    let accounts = result["value"].as_array().unwrap();
    assert_eq!(accounts.len(), 14);
    let data = |i: usize| {
        STANDARD
            .decode(accounts[i]["data"][0].as_str().unwrap())
            .unwrap()
    };
    let owner = |i: usize| {
        accounts[i]["owner"]
            .as_str()
            .unwrap()
            .parse::<Pubkey>()
            .unwrap()
    };
    let mint_program = pubkey!("mintzxW6Kckmeyh1h6Zfdj9QcYgCzhPSGiC8ChZ6fCx");
    let authority = pubkey!("J5K5tWj3nKfxuSkAJ25WTMf4u5EsxJRfUoRKKxgrfFGV");
    for (idx, program, slot, upgradeable, digest) in [
        (
            0,
            ore_api::ID,
            ORE_SLOT,
            true,
            "019acb3239049b2480820669dba7ea332276afec939707a8cb5767d77eff4eeb",
        ),
        (
            7,
            ENTROPY,
            ENTROPY_SLOT,
            true,
            "b64ffdfef7bb05839fbe0d24196697cc20de6bc72081031bc0523699181b18b1",
        ),
        (
            9,
            mint_program,
            385_580_504,
            false,
            "320b60486825e1515b657371a1e203828595389516ff2664aa9c89b56c568fd0",
        ),
    ] {
        assert_eq!((owner(idx), owner(idx + 1)), (LOADER, LOADER));
        assert_eq!(accounts[idx]["executable"], true);
        assert_eq!(accounts[idx + 1]["executable"], false);
        let a = data(idx);
        assert_eq!(&a[..4], &2u32.to_le_bytes());
        assert_eq!(&a[4..], program_data(program).as_ref());
        let d = data(idx + 1);
        assert_eq!(&d[..4], &3u32.to_le_bytes());
        assert_eq!(
            &d[4..12],
            &slot.to_le_bytes(),
            "deployment slot changed for {program}"
        );
        assert_eq!(d[12], u8::from(upgradeable));
        if upgradeable {
            assert_eq!(&d[13..45], authority.as_ref());
        }
        // Verify the ELF payload independently of loader metadata and zero padding.
        let code = &d[45..];
        let end = code.iter().rposition(|&b| b != 0).unwrap() + 1;
        let mut actual = String::new();
        for byte in hash(&code[..end]).to_bytes() {
            write!(&mut actual, "{byte:02x}").unwrap();
        }
        assert_eq!(actual, digest, "executable changed for {program}");
        println!("verified {program} {actual}");
        if program == ore_api::ID {
            if let Some(path) = std::env::var_os("ORE_ELF") {
                let local = std::fs::read(path).expect("read ORE_ELF");
                assert!(
                    local == code,
                    "rebuilt ORE differs from the deployed payload"
                );
                println!("matched all {} bytes of the ORE rebuild", code.len());
            }
        }
    }
    assert_eq!(owner(2), spl_token::ID);
    let ore = spl_token::state::Mint::unpack(&data(2)).unwrap();
    assert_eq!(ore.decimals, 11);
    assert!(ore.freeze_authority.is_none());
    let mint_authority = Pubkey::find_program_address(&[b"authority"], &mint_program).0;
    assert_eq!(ore.mint_authority.unwrap(), mint_authority);
    assert_eq!(owner(12), mint_program);
    for index in [3, 5, 6] {
        assert_eq!(owner(index), ore_api::ID);
    }
    assert_eq!(owner(4), spl_token::ID);
    assert_eq!(owner(11), ENTROPY);
    assert_eq!(
        hash(&data(6)).to_bytes(),
        CONFIG_HASH,
        "mining config changed"
    );
}
