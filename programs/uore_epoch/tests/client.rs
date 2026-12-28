use ::uore_epoch::{client::*, *};
use anchor_lang::{prelude::Pubkey, InstructionData};

#[test]
fn recovery_is_distinct_from_current_refunds_and_pending_mining() {
    let p = Protocol {
        progress_at: 100,
        ..Default::default()
    };
    let owner = Pubkey::new_unique();
    let mut e = MiningEpoch {
        id: 7,
        committed: 100,
        deployed: 80,
        remaining: 20,
        ..Default::default()
    };
    let mut r = MiningReceipt {
        authority: owner,
        epoch_id: 7,
        committed_sol: 25,
        ..Default::default()
    };
    let view = |e: &MiningEpoch, r: &MiningReceipt, t| summary(&p, owner, t, &[(e, r)]).unwrap();
    assert!(view(&e, &r, 99 + HALT).recoverable_epochs.is_empty());
    let stalled = view(&e, &r, 100 + HALT);
    assert_eq!(stalled.recoverable_epochs, [7]);
    assert_eq!(stalled.refundable_sol, 0);
    e.recovering = true;
    assert_eq!(view(&e, &r, 100 + HALT).refundable_sol, 5);
    r.refunded_sol = 5;
    assert!(view(&e, &r, 100 + HALT).refund_epochs.is_empty());
    e.remaining += 60;
    e.complete = true;
    e.expires = 200 + HALT;
    let expired = view(&e, &r, 200 + HALT);
    assert_eq!(expired.refund_epochs, [7]);
    assert_eq!(expired.refundable_sol, 15);
    assert_eq!(expired.needs_finalization, [7]);
    assert!(expired.recoverable_epochs.is_empty());
    assert!(summary(&p, Pubkey::new_unique(), 200 + HALT, &[(&e, &r)]).is_err());
    assert!(summary(&p, owner, 200 + HALT, &[(&e, &r), (&e, &r)]).is_err());
}

#[test]
fn refund_builder_binds_receipt_and_budget_without_native_dependency() {
    let owner = Pubkey::new_unique();
    let tx = refund_instruction(42, owner);
    assert_eq!(tx.program_id, ID);
    assert_eq!(tx.data, ::uore_epoch::instruction::ClaimSolRefund {}.data());
    assert_eq!(
        tx.accounts.iter().map(|m| m.pubkey).collect::<Vec<_>>(),
        [
            owner,
            epoch(42),
            pda(&[b"epoch_sol", &42u64.to_le_bytes()]),
            receipt(42, owner),
            solana_system_interface::program::ID
        ]
    );
    assert!(tx.accounts.iter().all(|a| !a.is_signer));
    let open = recover_instruction(42);
    assert_eq!(
        open.data,
        ::uore_epoch::instruction::RecoverUnspentCapital {}.data()
    );
    assert_eq!(open.accounts.len(), 2);
    assert_eq!(open.accounts[0].pubkey, pda(&[b"protocol"]));
    assert_eq!(open.accounts[1].pubkey, epoch(42));
}
