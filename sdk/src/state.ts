import { getAddressDecoder } from '@solana/addresses'
import { poolAddresses } from './instructions.js'
import { miningDay, netBacking, REWARD_CAP_BPS, ROUNDS_PER_DAY, type Pool, type Window } from './pool.js'
import { ORE, u64 } from './units.js'

/** Project the supply used by a redemption. Only mintedSupply is already on chain. */
export interface PoolView extends Pool, Window {
  slot: number
  observedAt: number
  roundsPerEpoch: number
  activeWeight: bigint
  pending: bigint
  mintedSupply: bigint
  syncShares: bigint
}

type Accounts = {
  protocol: DataView
  mint: DataView
  board: DataView
  miner: DataView | null
  treasury: DataView
}

export function check(ok: unknown, message: string): asserts ok {
  if (!ok) throw new Error(message)
}

const read = (a: DataView, offset: number) => a.getBigUint64(offset, true)
const wide = (a: DataView, offset: number) => read(a, offset) + (read(a, offset + 8) << 64n)
const at = (a: DataView, offset: number) =>
  getAddressDecoder().decode(new Uint8Array(a.buffer, a.byteOffset + offset, 32))

const FACTOR = 1n << 48n
const SIGN = 1n << 127n
const UNIT = 10n ** 18n

/** Protocol::fund on a copy, using mandatory synchronization before redemption. */
function previewFunding(p: DataView, pool: Pool, factor: bigint, w: bigint) {
  const delta = factor - wide(p, 160)
  const gain = pool.refined - read(p, 152)
  check(delta >= 0n && gain >= 0n, 'Refining baseline regressed')
  if (!w || !pool.supply) return 0n
  const cutoff = read(p, 184)
  const cap = (gain * w * BigInt(REWARD_CAP_BPS)) / (10_000n * (cutoff > w ? cutoff : w))
  const target = (delta * w) / FACTOR
  const q = target < cap ? target : cap
  const backing = netBacking(pool)
  check(q < backing, 'Invalid funding')
  const shares = u64((q * pool.supply) / (backing - q))
  const increment = (shares * UNIT + read(p, 208)) / w
  check(wide(p, 192) + increment < 1n << 128n && wide(p, 216) + shares < 1n << 128n, 'Reward index overflow')
  return shares
}

// Offsets include the eight-byte account prefix. The parity suite serializes
// the real Rust types so changes to Anchor or native layouts fail the tests.
export async function readState(
  { protocol: p, board, treasury, miner, mint }: Accounts,
  slot: number,
  observedAt: number,
  capacityBps: number,
): Promise<PoolView> {
  const addresses = await poolAddresses()
  check(
    p.byteLength === 256 && [45, 39, 101, 43, 115, 72, 131, 40].every((b, i) => p.getUint8(i) === b),
    'Protocol layout',
  )
  check(board.byteLength === 40 && board.getUint8(0) === 105, 'Board layout')
  check(treasury.byteLength === 48 && treasury.getUint8(0) === 104, 'Treasury layout')
  check(
    mint.byteLength === 82 &&
      mint.getUint32(0, true) === 1 &&
      at(mint, 4) === addresses.issuer &&
      mint.getUint8(44) === 11 &&
      mint.getUint8(45) === 1 &&
      mint.getUint32(46, true) === 0,
    'Invalid share mint',
  )
  check(
    read(p, 232) === 0n || BigInt(observedAt) < p.getBigInt64(240, true),
    'Finalize overdue rewards first',
  )
  const current = miningDay(read(p, 8), read(board, 8))
  const recoveryThrough = Number(read(p, 64))
  check(Number.isSafeInteger(recoveryThrough), 'Invalid recovery boundary')
  const mintedSupply = read(mint, 36)
  const locked = read(p, 48)
  const deployed = read(p, 96)
  const settled = read(p, 104)
  const unrefined = read(p, 144)
  const activeWeight = read(p, 176)
  const factor = wide(treasury, 16)
  check(factor < SIGN, 'Invalid treasury factor')
  let pending = 0n
  let refined = 0n
  if (miner) {
    check(
      miner.byteLength === 752 &&
        miner.getUint8(0) === 103 &&
        at(miner, 8) === addresses.authority &&
        read(miner, 40) === 1n &&
        read(miner, 688) === 0n,
      'Invalid native miner',
    )
    check(
      read(miner, 664) === (deployed > settled ? deployed : settled) &&
        read(miner, 48) === settled &&
        read(miner, 704) === unrefined,
      'Settle credited mining first',
    )
    const delta = factor - wide(miner, 672)
    check(delta >= 0n && delta * unrefined < SIGN, 'Invalid native accrual')
    pending = u64((delta * unrefined) / FACTOR)
    refined = u64(read(miner, 696) + pending)
    check(refined <= read(treasury, 32), 'Invalid treasury balance')
  } else {
    check(
      !deployed && !settled && !locked && !unrefined && !read(p, 152) && !mintedSupply,
      'Missing native miner',
    )
  }
  const pool = {
    unrefined,
    refined,
    globalUnrefined: read(treasury, 40),
    locked,
    supply: mintedSupply,
    capacityBps,
  }
  const backing = netBacking(pool)
  check(
    locked <= ORE &&
      mintedSupply >= locked &&
      backing <= 3_000_000n * ORE &&
      Boolean(mintedSupply) === Boolean(backing),
    'Invalid supply or backing',
  )
  const syncShares = miner ? previewFunding(p, pool, factor, activeWeight) : 0n
  return {
    ...pool,
    slot,
    observedAt,
    current,
    recoveryThrough,
    roundsPerEpoch: ROUNDS_PER_DAY,
    activeWeight,
    pending,
    mintedSupply,
    syncShares,
    supply: u64(mintedSupply + syncShares),
  }
}
