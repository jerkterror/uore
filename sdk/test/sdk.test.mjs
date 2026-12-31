import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  SOL,
  ORE,
  DAY_SECONDS,
  MAX_U64,
  parseUnits,
  formatUnits,
  bookingWindow,
  MIN_COMMITMENT,
  miningIntent,
  maximumPerEpoch,
  capacityOpen,
  quoteRedemption,
  minimumBurn,
  miningDay,
  planDeployment,
  ROUNDS_PER_DAY,
  estimateApy,
  bonusWeight,
  netBacking,
  createClient,
  decodeSnapshot,
  observation,
  walletOverview,
  walletYield,
} from '../dist/index.js'

const state = {
  unrefined: 1000n * ORE,
  refined: 225n * ORE,
  globalUnrefined: 100000n * ORE,
  supply: 1000n * ORE,
  locked: ORE,
  capacityBps: 250,
  roundsPerEpoch: 1100,
  activeWeight: 0n,
  rewardVault: 0n,
  current: 10,
  recoveryThrough: 0,
  revision: 'test.1',
  owner: 'test',
  observedAt: 999,
  previous: null,
  sol: 2n * SOL,
  shares: 5n * ORE,
  ore: 0n,
  principal: 0n,
  rewards: 0n,
  refund: 0n,
  receiptRent: 1n,
  walletFloor: 1000n,
  redemptionFee: 5000n,
}

test('exact token precision including values outside JS safe integers', () => {
  for (const unit of [SOL, ORE]) {
    for (const n of [0n, 1n, unit - 1n, unit, MAX_U64])
      assert.equal(parseUnits(formatUnits(n, unit), unit), n)
  }
  assert.equal(parseUnits('.01', SOL), MIN_COMMITMENT)
  for (const s of ['', '.', 'e3', '1e-8', '1,23', '-1', '0.0000000001', '18446744074'])
    assert.throws(() => parseUnits(s, SOL))
})

test('mining days use fixed round IDs and a whole number of lamports per tile', () => {
  assert.equal(ROUNDS_PER_DAY, 1100)
  const genesis = 517_312n
  assert.equal(miningDay(genesis, genesis + 1099n), 0)
  assert.equal(miningDay(genesis, genesis + 1100n), 1)
  assert.throws(() => miningDay(genesis, genesis - 1n))
  assert.equal(planDeployment(MIN_COMMITMENT), 85_875n)
  assert.equal(planDeployment(101n, 1), 100n)
  for (const n of [0, 1.5, 1101]) assert.throws(() => planDeployment(SOL, n))
})

test('README redemption and bonus use the native example balances', () => {
  assert.equal(netBacking(state), 1125n * ORE)
  assert.deepEqual(quoteRedemption(state, 5n * ORE), {
    bps: 50,
    burn: 5n * ORE,
    received: 562500000000n,
    nativeFee: ORE / 2n,
    remainder: 0n,
  })
  assert.equal(bonusWeight(state, ORE), 19984012789n)
  assert.equal(bonusWeight(state, 1n), 0n)
  assert.equal(bonusWeight({ ...state, refined: 0n }, ORE), 0n)
})

test('native minimum fee, last miner exception, locked supply and checked products', () => {
  assert.equal(netBacking({ ...state, unrefined: 1n, refined: 0n }), 0n)
  assert.equal(netBacking({ ...state, globalUnrefined: state.unrefined }), 1225n * ORE)
  assert.throws(() => netBacking({ ...state, globalUnrefined: 0n }))
  assert.throws(() => quoteRedemption(state, state.supply))
  assert.throws(() =>
    quoteRedemption({ ...state, unrefined: MAX_U64, globalUnrefined: MAX_U64, refined: 0n }, ORE),
  )
})

test('native claim is maximal without exceeding budget, even after independent burns', () => {
  const pool = { ...state, supply: state.supply - 13n }
  const min = minimumBurn(pool.supply)
  assert.throws(() => quoteRedemption(pool, min - 1n))
  for (let i = 1n; i < 9900n; i += 7n) {
    const limit = min * i + 4n
    const { burn, bps, remainder } = quoteRedemption(pool, limit)
    assert.equal(burn + remainder, limit)
    assert.equal(burn, (pool.supply * BigInt(bps) + 9999n) / 10000n)
    assert(burn <= limit && BigInt(bps + 1) * pool.supply > limit * 10000n)
  }
})

test('future bookings include receipt rent and enforce duration, final epoch and capacity', () => {
  assert.deepEqual(miningIntent(state, MIN_COMMITMENT).intent.ids, [11, 12, 13, 14, 15, 16, 17])
  assert.equal(miningIntent(state, MIN_COMMITMENT, 30).total, 30n * MIN_COMMITMENT)
  assert.throws(() => miningIntent(state, MIN_COMMITMENT - 1n, 1))
  for (const n of [0, 2.5, 31]) assert.throws(() => miningIntent(state, MIN_COMMITMENT, n))
  assert.throws(() => miningIntent(state, SOL, 2))
  assert.equal(bookingWindow({ ...state, current: 100 }).available, 0)
  assert.deepEqual(bookingWindow({ current: 95, recoveryThrough: 98 }), {
    first: 99,
    last: 100,
    available: 2,
  })
  const full = { ...state, globalUnrefined: 40000n * ORE }
  assert.equal(capacityOpen(full), false)
  assert.throws(() => miningIntent(full, SOL))
  assert(capacityOpen({ ...full, capacityBps: 500 }))
  assert(capacityOpen({ ...full, globalUnrefined: full.globalUnrefined + 1n }))
  assert.equal(quoteRedemption(full, ORE).bps, 10)
})

test('Max includes receipt funding, a funded wallet and one exit fee', () => {
  for (let n = 1; n <= 30; n++) {
    const max = maximumPerEpoch(state, n)
    const { total, rent } = miningIntent(state, max, n)
    const remainder = state.sol - total - rent - state.walletFloor - state.redemptionFee
    assert(remainder >= 0n && remainder < BigInt(n))
    assert.throws(() => miningIntent(state, max + 1n, n))
  }
})

test('public commitments need the reserve, while intake closure preserves exits', () => {
  assert.throws(() => miningIntent({ ...state, locked: ORE - 1n }, MIN_COMMITMENT), /bootstrap/)
  const closed = { ...state, current: 100 }
  assert.throws(() => miningIntent(closed, MIN_COMMITMENT), /closed/)
  assert.deepEqual(quoteRedemption(closed, ORE), quoteRedemption(state, ORE))
  assert.equal(capacityOpen({ ...state, unrefined: 0n, globalUnrefined: 0n }), false)
  assert.throws(() => bonusWeight({ ...state, supply: MAX_U64 }, ORE))
})

test('annualized NAV uses both supply observations and reports missing history', () => {
  const start = observation(state)
  assert.equal(estimateApy(start, start), null)
  const year = start.timestamp + 365 * 86400
  assert.equal(
    estimateApy(start, { backing: start.backing * 2n, supply: start.supply * 2n, timestamp: year }),
    0,
  )
  assert(
    Math.abs(estimateApy(start, { ...start, backing: (start.backing * 11n) / 10n, timestamp: year }) - 0.1) <
      1e-12,
  )
})

test('personal APY compounds daily gains on held capital and counts only funded bonuses', () => {
  const now = 30 * DAY_SECONDS
  // Change the invested amount daily. Treating cash flows as yield would create a huge return.
  const days = Array.from({ length: 30 }, (_, i) => {
    const opening = BigInt(i + 1) * ORE
    return {
      timestamp: i * DAY_SECONDS,
      opening,
      closing: opening + opening / 1000n,
      bonus: opening / 10000n,
    }
  })
  const { holdingApy, apy, earned } = walletYield(days, now)
  assert(Math.abs(holdingApy - (1.001 ** 365 - 1)) < 1e-12)
  assert(Math.abs(apy - (1.0011 ** 365 - 1)) < 1e-12)
  assert.equal(earned, (465n * ORE * 11n) / 10000n)
  const flat = days.map((d) => ({ ...d, closing: d.opening, bonus: 0n }))
  assert.deepEqual(walletYield(flat, now), { holdingApy: 0, apy: 0, earned: 0n })
  flat[12].closing -= 1n
  const loss = walletYield(flat, now)
  assert.equal(loss.earned, -1n)
  assert(loss.apy < 0)
  assert.equal(walletYield(days.slice(1), now), null)
  assert.equal(walletYield(days, now + DAY_SECONDS), null)
  assert.equal(walletYield(days.with(10, days[9]), now), null)
  assert.equal(walletYield(days.with(12, { ...days[12], opening: 0n }), now), null)
  assert.throws(() => walletYield(days.with(9, { ...days[9], bonus: -1n }), now))
})

test('wallet status follows receipts, independently of bonus eligibility and pool availability', () => {
  const receipt = (id, status) => ({ id, status, committed: SOL, principalCollected: 0n, bonusCollected: 0n })
  const view = (days, extra = {}) =>
    walletOverview({
      ...state,
      position: { days, history: [], nextExpiry: null, finalExpiry: null },
      ...extra,
    }).mining
  assert.equal(walletOverview(state).mining, null)
  assert.equal(walletOverview(state).performance, null)
  assert.equal(view([]).status, 'Idle')
  assert.equal(view([receipt(8, 'skipped')]).status, 'Skipped')
  const done = receipt(9, 'complete')
  const current = receipt(10, 'current')
  const next = receipt(11, 'scheduled')
  assert.equal(view([done]).status, 'Complete')
  assert.equal(view([done, next]).status, 'Scheduled')
  const active = view([done, current, next])
  assert.equal(active.status, 'Active')
  assert.equal(active.current.id, 10)
  assert.equal(active.next.id, 11)
  assert.equal(active.committed, 3n * SOL)
  assert.equal(view([current], { globalUnrefined: 40000n * ORE }).status, 'At capacity')
  assert.equal(view([receipt(9, 'settling'), next]).status, 'Settling')
  assert.equal(view([receipt(9, 'recovery'), next]).status, 'Recovery')
})

test('wallet decoding keeps token precision, sorts bookings and rejects ambiguous receipts', () => {
  const raw = JSON.parse(JSON.stringify(state, (_, x) => (typeof x === 'bigint' ? x.toString() : x)))
  const first = {
    id: 11,
    status: 'scheduled',
    committed: '9007199254740993',
    principalCollected: '0',
    bonusCollected: '0',
  }
  const prior = { ...first, id: 8, status: 'complete', principalCollected: '23', bonusCollected: '4' }
  const read = (days, fields = {}) =>
    decodeSnapshot({
      ...raw,
      principal: '2',
      rewards: '1',
      rewardVault: '1',
      position: {
        days,
        nextExpiry: raw.observedAt + 1,
        finalExpiry: raw.observedAt + DAY_SECONDS + 1,
        history: [],
        ...fields,
      },
    })
  const snapshot = read([first, prior])
  assert.deepEqual(
    snapshot.position.days.map((day) => day.id),
    [8, 11],
  )
  const wallet = walletOverview(snapshot)
  assert.equal(wallet.owned, state.shares + 3n)
  assert.equal(wallet.mining.committed, 2n * 9007199254740993n)
  assert.equal(wallet.mining.mined, 25n)
  assert.equal(wallet.mining.bonuses, 5n)
  assert.equal(wallet.mining.firstExpiryDays, 1)
  assert.equal(wallet.mining.lastExpiryDays, 2)
  assert.equal(wallet.performance, null)
  assert.throws(() => read([first, first]))
  assert.throws(() => read([{ ...first, status: 'current' }]))
  assert.throws(() => read([{ ...first, status: 'settling' }]))
  assert.throws(() => read([{ ...first, committed: '0' }]))
  // Recovery can finalize a future booking without a deployment.
  assert.equal(
    walletOverview(read([{ ...first, status: 'skipped' }], { nextExpiry: null, finalExpiry: null })).mining
      .status,
    'Skipped',
  )
  assert.throws(() => read([{ ...first, committed: 5 }]))
  assert.throws(() => read([prior], { nextExpiry: null }))
  assert.throws(() => read([prior], { nextExpiry: raw.observedAt }))
  assert.throws(() => read([prior], { history: [{ timestamp: 5, opening: 1, closing: '1', bonus: '1' }] }))
})

test('transport receives only the frozen IDs and exact native limits from the displayed state', async () => {
  const raw = JSON.parse(JSON.stringify(state, (_, x) => (typeof x === 'bigint' ? x.toString() : x)))
  assert.deepEqual(decodeSnapshot(raw), state)
  for (const roundsPerEpoch of [undefined, 0, -1, 1.5, 1000, '1100']) {
    assert.throws(() => decodeSnapshot({ ...raw, roundsPerEpoch }))
  }
  assert.throws(() => decodeSnapshot({ ...raw, supply: 1e15 }))
  assert.throws(() => decodeSnapshot({ ...raw, locked: raw.supply }))
  const sent = []
  const client = createClient({
    read: async () => state,
    submit: async (rev, intent) => {
      sent.push([rev, intent])
      return state
    },
  })
  await client.mine(state, MIN_COMMITMENT, 1)
  await client.redeem(state, ORE + 1n)
  assert.throws(() => client.redeem(state, state.shares + 1n))
  assert.throws(() => client.collect(state))
  await client.collect({ ...state, rewards: 1n })
  assert.deepEqual(sent, [
    ['test.1', { action: 'mine', ids: [11], perEpoch: MIN_COMMITMENT }],
    ['test.1', { action: 'redeem', bps: 10, maxBurn: ORE, minOutput: 112500000000n, fee: 5000n }],
    ['test.1', { action: 'collect' }],
  ])
})
