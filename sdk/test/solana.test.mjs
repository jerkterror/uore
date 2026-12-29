import { test } from 'node:test'
import assert from 'node:assert/strict'
import { MIN_COMMITMENT, MAX_U64, ORE, quoteRedemption } from '@liquore/sdk'
import {
  PROGRAM,
  collectInstruction,
  createPoolReader,
  dayAddresses,
  miningInstructions,
  poolAddresses,
  redeemInstruction,
  refundInstruction,
} from '@liquore/sdk/solana'

const owner = '8qbHbw2BbbTHBW1sbeqakYXVgqAPMJLsmG6rn9xR5XQ'

test('wallet instructions use fixed programs, signer roles and receipt beneficiaries', async () => {
  const d = await dayAddresses(owner, 4)
  const other = await dayAddresses(PROGRAM, 4)
  assert.equal(d.budget, other.budget)
  assert.notEqual(d.receipt, other.receipt)
  assert.notEqual(d.receipt, (await dayAddresses(owner, 5)).receipt)
  const collect = await collectInstruction(owner, 4)
  assert.deepEqual(
    collect.accounts.filter((m) => m.role >= 2).map((m) => m.address),
    [owner],
  )
  assert(collect.accounts.some((m) => m.address === d.receipt))
  const refund = await refundInstruction(owner, 4)
  assert.equal(refund.programAddress, PROGRAM)
  assert.equal(refund.accounts[0].address, owner)
  assert.equal(refund.accounts[2].address, d.budget)
  assert.equal(refund.accounts[3].address, d.receipt)
  assert(!refund.accounts.some((m) => m.role >= 2))
  const v = await poolAddresses()
  assert(Object.isFrozen(v))
  assert.equal(v.mint, '4tDke17aMsWVUef5EQfFWQBV2yjz28SLBqARNLPSrbNa')
})

test('reject unsupported days, terms and invalid addresses before building instructions', async () => {
  const commitment = (ids, perEpoch = MIN_COMMITMENT) =>
    miningInstructions(owner, { action: 'mine', perEpoch, ids })
  for (const ids of [
    [],
    [1, 3],
    [1, 1],
    [5, 4],
    [0],
    [101],
    [1.5],
    Array(2),
    Array.from({ length: 31 }, (_, i) => i + 1),
  ])
    await assert.rejects(commitment(ids))
  await assert.rejects(commitment([1], MIN_COMMITMENT - 1n))
  await assert.rejects(commitment([1, 2], MAX_U64))
  await assert.rejects(collectInstruction('bad address', 1))
  await assert.rejects(collectInstruction(owner, 2, 'none'))
  const quote = quoteRedemption(
    {
      unrefined: 20n * ORE,
      refined: ORE,
      globalUnrefined: 30n * ORE,
      supply: 20n * ORE,
      locked: ORE,
      capacityBps: 250,
    },
    ORE,
  )
  await assert.rejects(redeemInstruction(owner, quote, 0n))
  await assert.rejects(redeemInstruction(owner, quote, MAX_U64 + 1n))
  for (const override of [{ bps: 0 }, { bps: 1.2 }, { bps: 10001 }, { burn: 0n }, { received: 0n }]) {
    await assert.rejects(redeemInstruction(owner, { ...quote, ...override }, 42n))
  }
})

test('reader checks endpoint and caller-supplied release information before querying', () => {
  const config = {
    endpoint: 'http://127.0.0.1:8899',
    genesisHash: owner,
    reviewedProgram: Uint8Array.of(127, 69, 76, 70),
    capacityBps: 250,
  }
  assert.throws(() => createPoolReader({ ...config, endpoint: 'http://example.com:8899' }))
  assert.throws(() => createPoolReader({ ...config, capacityBps: 0 }))
  assert.throws(() => createPoolReader({ ...config, genesisHash: 'bad hash' }))
  assert.throws(() => createPoolReader({ ...config, reviewedProgram: new Uint8Array() }))
})
