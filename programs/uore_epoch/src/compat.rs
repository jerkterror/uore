//! Pin compatible deployments by canonical ProgramData address and deployment
//! slot. Full executable hashes are checked by the offline compatibility test.
//! No administrator can change these pins through a program instruction.
use super::*;
use solana_program::hash::hash;

pub const LOADER: Pubkey = pubkey!("BPFLoaderUpgradeab1e11111111111111111111111");
pub const ENTROPY: Pubkey = pubkey!("3jSkUuYBoJzQPMEzTvkDFXCZUBksPamrVhrnHR9igu2X");
pub const ORE_SLOT: u64 = 487_613_402;
pub const ENTROPY_SLOT: u64 = 428_925_245;
pub const CONFIG_HASH: [u8; 32] = [
    133, 71, 97, 32, 239, 160, 122, 12, 210, 237, 191, 163, 70, 130, 177, 49, 189, 77, 65, 20, 60,
    212, 181, 208, 224, 1, 182, 67, 36, 147, 200, 164,
];

pub fn program_data(program: Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[program.as_ref()], &LOADER).0
}

pub fn checked_version(info: &AccountInfo, program: Pubkey, slot: u64) -> Result<()> {
    require_keys_eq!(*info.key, program_data(program), Fault::Version);
    require_keys_eq!(*info.owner, LOADER, Fault::Version);
    let data = info.try_borrow_data()?;
    require!(
        data.len() > 45 && data[..4] == 3u32.to_le_bytes() && data[4..12] == slot.to_le_bytes(),
        Fault::Version
    );
    Ok(())
}

pub fn check_mining(entropy: &AccountInfo, config: &AccountInfo) -> Result<()> {
    checked_version(entropy, ENTROPY, ENTROPY_SLOT)?;
    require_keys_eq!(*config.key, CONFIG_ADDRESS, Fault::Version);
    require_keys_eq!(*config.owner, ore_api::ID, Fault::Version);
    require!(
        hash(&config.try_borrow_data()?).to_bytes() == CONFIG_HASH,
        Fault::Version
    );
    Ok(())
}
