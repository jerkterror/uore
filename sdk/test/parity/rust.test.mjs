import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { getAddressEncoder } from '@solana/addresses'
import { test } from 'node:test'
import {
  BONUS_DAYS,
  DAY_SECONDS,
  DEFAULT_EPOCHS,
  LAST_EPOCH,
  MAX_EPOCHS,
  MIN_COMMITMENT,
  ORE,
  ROUNDS_PER_DAY,
  REWARD_CAP_BPS,
  bonusWeight,
  capacityOpen,
  netBacking,
  planDeployment,
  quoteRedemption,
} from '@liquore/sdk'
import {
  PROGRAM,
  collectInstruction,
  createPoolReader,
  initializeDayInstruction,
  miningInstructions,
  poolAddresses,
  redeemInstruction,
  refundInstruction,
  syncRewardsInstruction,
} from '@liquore/sdk/solana'
import { ORE_SLOT } from '../../dist/rpc.js'
import { readState } from '../../dist/state.js'

const args = ['run', '--quiet', '--locked', '-p', 'liquore-ops', '--example', 'sdk_vectors']
if (process.env.CAPACITY_FIVE === '1') args.push('--features', 'capacity-five')
const rust = JSON.parse(execFileSync('cargo', args, { encoding: 'utf8' }))

test('program parameters and every remaining round count match Rust', () => {
  assert.equal(rust.program, PROGRAM)
  assert.equal(BigInt(rust.oreSlot), ORE_SLOT)
  assert.equal(rust.length, ROUNDS_PER_DAY)
  assert.equal(BigInt(rust.minimum), MIN_COMMITMENT)
  assert.equal(rust.last, LAST_EPOCH)
  assert.equal(rust.defaultDays, DEFAULT_EPOCHS)
  assert.equal(rust.maxDays, MAX_EPOCHS)
  assert.equal(rust.term, BONUS_DAYS * DAY_SECONDS)
  assert.equal(rust.rewardCapBps, REWARD_CAP_BPS)
  assert.equal(REWARD_CAP_BPS, 1500)
  assert.equal(BigInt(rust.reserve), ORE)
  assert.equal(rust.capacity, process.env.CAPACITY_FIVE === '1' ? 500 : 250)
  rust.budgets.forEach((gross, i) => assert.equal(planDeployment(MIN_COMMITMENT, i + 1), BigInt(gross)))
})

function checkQuote(pool, expected) {
  const limit = (pool.supply * BigInt(expected.bps) + 9999n) / 10000n
  if (expected.error === 'reserve')
    return assert.throws(() => quoteRedemption(pool, limit), /Reserve protected/)
  if (expected.error === 'native')
    return assert.throws(() => quoteRedemption(pool, limit), /u64|No redeemable/)
  const actual = quoteRedemption(pool, limit)
  assert.equal(actual.bps, expected.bps)
  assert.equal(actual.burn, BigInt(expected.burn))
  assert.equal(actual.nativeFee, BigInt(expected.fee))
  assert.equal(actual.received, BigInt(expected.received))
}

test('net backing, native fees, independent burns, bonus weights and overflows match Rust', () => {
  for (const row of rust.prices) {
    const pool = {
      unrefined: BigInt(row.unrefined),
      refined: BigInt(row.refined),
      globalUnrefined: BigInt(row.globalUnrefined),
      supply: BigInt(row.supply),
      locked: ORE,
      capacityBps: rust.capacity,
    }
    assert.equal(netBacking(pool), BigInt(row.backing))
    assert.equal(capacityOpen(pool), row.open)
    assert.equal(bonusWeight(pool, BigInt(row.award)), BigInt(row.weight))
    row.quotes.forEach((q) => checkQuote(pool, q))
  }
})

test('Rust account layouts, pending ORE and mandatory sync with capped and expired weights', async () => {
  for (const bank of rust.banks) {
    const [protocol, miner, treasury, board, mint] = bank.accounts.map(
      ([, , bytes]) => new DataView(Uint8Array.from(Buffer.from(bytes, 'base64')).buffer),
    )
    const pool = await readState({ protocol, miner, treasury, board, mint }, 42, 1800000000, rust.capacity)
    assert.equal(pool.current, 3)
    assert.equal(pool.recoveryThrough, 2)
    assert.equal(pool.pending, BigInt(bank.pending))
    assert.equal(pool.syncShares, BigInt(bank.funded))
    assert.equal(pool.supply, BigInt(bank.supply))
    assert.equal(pool.supply, pool.mintedSupply + pool.syncShares)
    assert.equal(netBacking(pool), BigInt(bank.backing))
    checkQuote(pool, bank.quote)
    // A native checkpoint can run independently of financial settlement.
    miner.setBigUint64(48, 1151n, true)
    await assert.rejects(
      readState({ protocol, miner, treasury, board, mint }, 42, 1800000000, rust.capacity),
      /Settle/,
    )
  }
})

test('program ID, account order, writable and signer roles and instruction bytes match Rust', async () => {
  const { user } = rust
  const check = (ix, expected) => assert.deepEqual({ ...ix, data: [...ix.data] }, expected)
  check(await initializeDayInstruction(user, 4), rust.open)
  const commitments = await miningInstructions(user, {
    action: 'mine',
    ids: rust.ids,
    perEpoch: MIN_COMMITMENT,
  })
  assert.equal(commitments.length, rust.commit.length)
  commitments.forEach((ix, i) => check(ix, rust.commit[i]))
  for (const [i, part] of ['principal', 'rewards', 'all'].entries())
    check(await collectInstruction(user, 4, part), rust.collect[i])
  check(await refundInstruction(user, 4), rust.refund)
  check(await syncRewardsInstruction(), rust.sync)
  const quote = quoteRedemption(
    {
      unrefined: 1000n * ORE,
      refined: 225n * ORE,
      globalUnrefined: 100000n * ORE,
      supply: 1000n * ORE,
      locked: ORE,
      capacityBps: rust.capacity,
    },
    5n * ORE,
  )
  check(await redeemInstruction(user, quote, 123456n), rust.redeem)
})

test('confirmed RPC requires the reviewed deployment, valid accounts and a monotone slot', async (t) => {
  const v = await poolAddresses()
  const ledger = rust.user
  const loader = 'BPFLoaderUpgradeab1e11111111111111111111111'
  const image = Buffer.from([127, 69, 76, 70, 1])
  const program = Buffer.alloc(36)
  program.writeUInt32LE(2)
  program.set(getAddressEncoder().encode(v.programData), 4)
  const wrapper = Buffer.alloc(45 + image.length)
  wrapper.writeUInt32LE(3)
  wrapper.set(image, 45)
  const ore = Buffer.alloc(46)
  ore.writeUInt32LE(3)
  ore.writeBigUInt64LE(ORE_SLOT, 4)
  const clock = Buffer.alloc(40)
  clock.writeBigInt64LE(BigInt(Math.floor(Date.now() / 1000)), 32)
  let slot = 42
  let genesis = ledger
  const accounts = new Map()
  function set(key, owner, bytes, executable = false) {
    accounts.set(key, { owner, executable, data: [Buffer.from(bytes).toString('base64'), 'base64'] })
  }
  for (const [key, owner, data] of rust.banks[2].accounts) set(key, owner, Buffer.from(data, 'base64'))
  set(PROGRAM, loader, program, true)
  set(v.programData, loader, wrapper)
  set(v.oreData, loader, ore)
  t.mock.method(globalThis, 'fetch', async (_, request) => {
    const { method, params, id } = JSON.parse(request.body)
    let result = genesis
    if (method === 'getMultipleAccounts') {
      const [keys, config] = params
      assert.equal(config.commitment, 'confirmed')
      clock.writeBigUInt64LE(BigInt(slot))
      set('SysvarC1ock11111111111111111111111111111111', 'Sysvar1111111111111111111111111111111111111', clock)
      result = { context: { slot }, value: keys.map((k) => accounts.get(k)) }
    } else assert.equal(method, 'getGenesisHash')
    return Response.json({ jsonrpc: '2.0', id, result })
  })
  const config = {
    endpoint: 'http://127.0.0.1:8899',
    genesisHash: ledger,
    reviewedProgram: image,
    capacityBps: rust.capacity,
  }
  const read = createPoolReader(config)
  const pool = await read(42)
  assert.equal(pool.supply, BigInt(rust.banks[2].supply))
  slot = 41
  await assert.rejects(read(), /Stale/)
  slot = 43
  await assert.rejects(read(44), /Stale/)
  assert.equal((await read()).slot, 43)
  genesis = PROGRAM
  await assert.rejects(read(), /ledger/)
  genesis = ledger
  const saved = accounts.get(v.mint)
  accounts.set(v.mint, { ...saved, owner: PROGRAM })
  await assert.rejects(read(), /invalid Solana account/)
  accounts.set(v.mint, saved)
  const changed = Buffer.from(image)
  changed[4]++
  await assert.rejects(createPoolReader({ ...config, reviewedProgram: changed })(), /Unreviewed program/)
  wrapper[4]++
  set(v.programData, loader, wrapper)
  await assert.rejects(read(), /Wrapper changed/)
})
