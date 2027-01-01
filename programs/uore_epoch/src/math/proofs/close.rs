//! Check the actual close handler on a quarter-share receipt. Kani can
//! represent the serialized accounts field by field when CBMC's array
//! limit covers their size. The runner sets this limit for the harnesses.
use super::*;
use anchor_lang::Discriminator;

#[kani::proof]
#[kani::unwind(33)]
fn closure_requires_every_entitlement() {
    // Construct Anchor's account wrappers with real discriminators. The
    // address and signer constraints are exercised in the local VM.
    let key = Pubkey::new_from_array([1; 32]);
    let day_key = Pubkey::new_from_array([2; 32]);
    let receipt_key = Pubkey::new_from_array([3; 32]);
    let mut owner_lamports = 1;
    let mut day_lamports = 1;
    let mut receipt_lamports = 1;
    let mut day_bytes = [0u8; 8 + MiningEpoch::INIT_SPACE];
    let mut receipt_bytes = [0u8; 8 + MiningReceipt::INIT_SPACE];
    day_bytes[..8].copy_from_slice(MiningEpoch::DISCRIMINATOR);
    receipt_bytes[..8].copy_from_slice(MiningReceipt::DISCRIMINATOR);
    let owner = AccountInfo::new(
        &key,
        true,
        true,
        &mut owner_lamports,
        &mut [],
        &anchor_lang::system_program::ID,
        false,
        0,
    );
    let day = AccountInfo::new(
        &day_key,
        false,
        true,
        &mut day_lamports,
        &mut day_bytes,
        &ID,
        false,
        0,
    );
    let receipt = AccountInfo::new(
        &receipt_key,
        false,
        true,
        &mut receipt_lamports,
        &mut receipt_bytes,
        &ID,
        false,
        0,
    );
    let mut context = CloseReceipt {
        authority: Signer::try_from(&owner).unwrap_or_else(|_| panic!("owner")),
        epoch: Account::try_from(&day).unwrap_or_else(|_| panic!("day")),
        receipt: Account::try_from(&receipt).unwrap_or_else(|_| panic!("receipt")),
    };
    // Keep the denominator a power of two. Check all three payment counters
    // independently, including overpaid or mismatched receipts. With a four
    // unit index change, the reward pool is 4 * weight. It must fit in u64
    // before computing the quarter entitlement.
    const BUDGET: u64 = 1 << 30;
    let remaining: u64 = kani::any();
    kani::assume(remaining <= BUDGET);
    let principal: u64 = kani::any();
    let weight: u64 = kani::any();
    let complete = kani::any();
    let finalized = kani::any();
    let n: u64 = kani::any();
    context.epoch.set_inner(MiningEpoch {
        id: 1,
        complete,
        rebate_finalized: finalized,
        outstanding: n,
        committed: BUDGET,
        remaining,
        principal,
        weight,
        start_index: UNIT,
        end_index: 5 * UNIT,
        ..Default::default()
    });
    context.receipt.set_inner(MiningReceipt {
        epoch_id: kani::any(),
        authority: key,
        committed_sol: BUDGET / 4,
        refunded_sol: kani::any(),
        collected_principal_shares: kani::any(),
        collected_rebate_shares: kani::any(),
    });
    let r = &context.receipt;
    let right_day = r.epoch_id == 1;
    let paid = r.refunded_sol == remaining / 4
        && r.collected_principal_shares == principal / 4
        && r.collected_rebate_shares == weight;
    let valid = right_day && weight <= u64::MAX / 4 && n > 0;
    let ok = context.finish().is_ok();
    assert_eq!(ok, complete && finalized && valid && paid);
    assert_eq!(context.epoch.outstanding, if ok { n - 1 } else { n });
    kani::cover!(
        ok && n == 1 && weight > 0 && principal > 4 && remaining > 4,
        "last receipt paid in all three assets"
    );
    kani::cover!(
        ok && remaining < 4 && principal < 4 && weight == 0,
        "all three rights round to zero or are empty"
    );
    kani::cover!(
        !ok && valid && paid && complete && !finalized,
        "earning period still active"
    );
    kani::cover!(
        !ok && complete && finalized && right_day && n > 0 && paid && weight > u64::MAX / 4,
        "overflow in the reward pot prevents closure"
    );
}
