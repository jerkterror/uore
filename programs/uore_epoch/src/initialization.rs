//! Single-use access. No ongoing configuration or administrative instruction.
use super::*;

pub const SQUADS_V4: Pubkey = pubkey!("SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf");
pub const REVIEW_SECONDS: u32 = 86_400;

#[cfg(feature = "authenticated-init")]
pub const BOOTSTRAP: Pubkey = Pubkey::from_str_const(env!("LIQUORE_BOOTSTRAP"));
#[cfg(feature = "authenticated-init")]
pub const COUNCIL: Pubkey = Pubkey::from_str_const(env!("LIQUORE_COUNCIL"));

pub fn upgrade_vault(council: Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"multisig", council.as_ref(), b"vault", &[0]], &SQUADS_V4).0
}

/// Classic SPL Token controls this namespace. A wrapper replacement cannot
/// sign for it. The token account itself remains at the original wrapper PDA.
/// System and incinerator owners have special SPL burn semantics and are never used.
pub fn reserve_owner(mint: Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"liquore-reserve-v1", mint.as_ref()], &token::ID).0
}

pub fn first_reserve(rent: &Rent) -> Result<u64> {
    add(
        add(
            rent.minimum_balance(0),
            rent.minimum_balance(8 + size_of::<Miner>()),
        )?,
        CHECKPOINT_FEE,
    )
}

/// Bounded prefix of the immutable v4 Borsh account. Check length before reading
/// the seven members. No allocations from a user-supplied vector length.
#[derive(AnchorDeserialize)]
struct CouncilPrefix {
    discriminator: [u8; 8],
    create_key: Pubkey,
    config_authority: Pubkey,
    threshold: u16,
    time_lock: u32,
    _transaction_index: u64,
    _stale_transaction_index: u64,
    _rent_collector: Option<Pubkey>,
    bump: u8,
    count: u32,
}

/// Governance at the instant of initialization. A future loader upgrade or
/// approved multisig configuration change is outside the wrapper's control.
pub fn council_members(key: Pubkey, mut data: &[u8]) -> Result<[Pubkey; 7]> {
    let c = CouncilPrefix::deserialize(&mut data).map_err(|_| error!(Fault::Governance))?;
    let (expected, bump) = Pubkey::find_program_address(
        &[b"multisig", b"multisig", c.create_key.as_ref()],
        &SQUADS_V4,
    );
    require!(
        c.discriminator == [224, 116, 121, 186, 68, 161, 79, 236]
            && expected == key
            && c.bump == bump
            && c.threshold == 5
            && c.count == 7
            && c.config_authority == Pubkey::default()
            && c.time_lock >= REVIEW_SECONDS,
        Fault::Governance
    );
    let mut members = [Pubkey::default(); 7];
    for i in 0..members.len() {
        let (member, mask) =
            <(Pubkey, u8)>::deserialize(&mut data).map_err(|_| error!(Fault::Governance))?;
        require!(
            mask == 7 && member != Pubkey::default() && !members[..i].contains(&member),
            Fault::Governance
        );
        members[i] = member;
    }
    Ok(members)
}

pub fn check_loader(data: &[u8], authority: Pubkey) -> Result<()> {
    require!(
        data.len() > 45
            && data[..4] == 3u32.to_le_bytes()
            && data[12] == 1
            && &data[13..45] == authority.as_ref(),
        Fault::Governance
    );
    Ok(())
}

impl Initialize<'_> {
    #[cfg(feature = "authenticated-init")]
    fn authorize(&self) -> Result<()> {
        require!(
            self.payer.key() == BOOTSTRAP && BOOTSTRAP != Pubkey::default(),
            Fault::Bootstrap
        );
        let council = self.council.as_ref().ok_or(error!(Fault::Governance))?;
        let program = self
            .wrapper_data
            .as_ref()
            .ok_or(error!(Fault::Governance))?;
        require!(
            council.key() == COUNCIL
                && *council.owner == SQUADS_V4
                && program.key() == program_data(ID)
                && *program.owner == LOADER,
            Fault::Governance
        );
        let members = council_members(COUNCIL, &council.try_borrow_data()?)?;
        let vault = upgrade_vault(COUNCIL);
        require!(
            !members.contains(&BOOTSTRAP) && BOOTSTRAP != vault,
            Fault::Governance
        );
        check_loader(&program.try_borrow_data()?, vault)
    }

    #[cfg(not(feature = "authenticated-init"))]
    fn authorize(&self) -> Result<()> {
        require!(
            Clock::get()?.slot < 100 && self.council.is_none() && self.wrapper_data.is_none(),
            Fault::Phase
        );
        Ok(())
    }

    pub fn setup(&mut self) -> Result<()> {
        self.authorize()?;
        checked_version(&self.ore_data, ore_api::ID, ORE_SLOT)?;
        check_mining(&self.entropy_data, &self.config)?;
        let genesis = read::<Board>(&self.board)?.round_id;
        require!(genesis > 0, Fault::Native);
        add(genesis, (LAST_PILOT_EPOCH + 1) * LENGTH)?;
        require!(
            self.miner.data_is_empty()
                && self.automation.data_is_empty()
                && self.authority.data_is_empty(),
            Fault::Native
        );
        require!(
            self.authority.lamports() >= first_reserve(&Rent::get()?)?,
            Fault::Budget
        );
        check_capacity(&self.protocol, &self.miner, &self.treasury)?;
        self.protocol.genesis = genesis;
        self.protocol.bootstrap = self.payer.key();
        self.create_tokens()
    }
}
