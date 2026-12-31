import { SOL, u64 } from './units.js'

export const MIN_COMMITMENT = SOL / 100n
export const MAX_EPOCHS = 30
export const DEFAULT_EPOCHS = 7
export const LAST_EPOCH = 100
export const ROUNDS_PER_DAY = 1_100
export const REWARD_CAP_BPS = 1_500
export const BONUS_DAYS = 180
const BPS = 10_000n

/** Native round IDs determine the schedule. A missed deployment still counts. */
export function miningDay(genesis: bigint, round: bigint) {
  const id = u64(u64(round) - u64(genesis)) / BigInt(ROUNDS_PER_DAY)
  if (id > BigInt(Number.MAX_SAFE_INTEGER)) throw new RangeError('Invalid mining day')
  return Number(id)
}

/** Aggregate gross deployment in lamports, before the original target ceiling. */
export function planDeployment(remaining: bigint, roundsLeft = ROUNDS_PER_DAY) {
  if (!Number.isInteger(roundsLeft) || roundsLeft < 1 || roundsLeft > ROUNDS_PER_DAY)
    throw new RangeError('Invalid number of rounds')
  const divisor = 100_000n + 10_504n * BigInt(roundsLeft - 1)
  return ((u64(remaining) * 100_000n) / divisor / 25n) * 25n
}

/** One consistent snapshot, after mandatory reward funding. All token amounts are atoms. */
export interface Pool {
  unrefined: bigint
  refined: bigint
  globalUnrefined: bigint
  supply: bigint
  locked: bigint
  capacityBps: number
}

function fee(claim: bigint, global: bigint) {
  if (u64(claim) > u64(global)) throw new RangeError('Inconsistent unrefined totals')
  if (claim === 0n || claim === global) return 0n
  return claim / 10n || 1n
}

export function netBacking(pool: Pool) {
  return u64(pool.unrefined - fee(pool.unrefined, pool.globalUnrefined) + u64(pool.refined))
}

export function capacityOpen(pool: Pool) {
  if (!Number.isInteger(pool.capacityBps) || pool.capacityBps < 1 || pool.capacityBps > 10_000)
    throw new RangeError('Invalid ownership limit')
  netBacking(pool)
  return pool.unrefined * BPS < pool.globalUnrefined * BigInt(pool.capacityBps)
}

/** 100% of surrendered productive exposure. Funding is capped separately. */
export function bonusWeight(pool: Pool, award: bigint) {
  const before = netBacking(pool)
  if (!u64(award) || !u64(pool.supply) || !before) return 0n
  const after = netBacking({
    ...pool,
    unrefined: pool.unrefined + award,
    globalUnrefined: pool.globalUnrefined + award,
  })
  const issued = ((after - before) * pool.supply) / before
  u64(pool.supply + issued)
  if (issued === 0n) return 0n
  return (award * pool.refined) / after
}

export function minimumBurn(supply: bigint) {
  return (u64(supply) + BPS - 1n) / BPS
}

/** The largest whole native claim that fits a share budget. Never round the budget up. */
export function quoteRedemption(pool: Pool, maxBurn: bigint) {
  if (!netBacking(pool) || !u64(pool.supply)) throw new RangeError('Empty pool')
  if (u64(maxBurn) > pool.supply - u64(pool.locked)) throw new RangeError('Reserve protected')
  const bps = (maxBurn * BPS) / pool.supply
  if (bps === 0n) throw new RangeError('Below one native basis point')
  const burn = (pool.supply * bps + BPS - 1n) / BPS
  if (bps !== BPS && burn === pool.supply) throw new RangeError('Partial final burn')
  // The native program multiplies in u64, even though JS can represent larger values.
  const unrefined = u64(pool.unrefined * bps) / BPS
  const refined = u64(pool.refined * bps) / BPS
  const nativeFee = fee(unrefined, pool.globalUnrefined)
  const received = u64(unrefined + refined) - nativeFee
  if (!received) throw new RangeError('No redeemable ORE')
  return { bps: Number(bps), burn, received, nativeFee, remainder: maxBurn - burn }
}

export interface Window {
  current: number
  recoveryThrough: number
}

export function bookingWindow({ current, recoveryThrough }: Window) {
  if (![current, recoveryThrough].every((n) => Number.isSafeInteger(n) && n >= 0))
    throw new RangeError('Invalid mining day')
  const first = Math.max(current, recoveryThrough) + 1
  const last = Math.min(current + MAX_EPOCHS, LAST_EPOCH)
  return { first, last, available: Math.max(0, last - first + 1) }
}

export function planMining(window: Window, perEpoch: bigint, epochs: number) {
  const { first, available } = bookingWindow(window)
  if (!Number.isInteger(epochs) || epochs < 1 || epochs > available)
    throw new RangeError('Mining days unavailable')
  if (u64(perEpoch) < MIN_COMMITMENT) throw new RangeError('Minimum 0.01 SOL per mining day')
  const ids = Array.from({ length: epochs }, (_, i) => first + i)
  return { ids, perEpoch, total: u64(perEpoch * BigInt(epochs)) }
}

export interface Observation {
  backing: bigint
  supply: bigint
  timestamp: number
}

/** Fractional, geometrically annualized NAV change. For display only. */
export function estimateApy(start: Observation, end: Observation): number | null {
  const seconds = end.timestamp - start.timestamp
  if (
    !Number.isSafeInteger(seconds) ||
    seconds < 86400 ||
    !u64(start.backing) ||
    !u64(start.supply) ||
    !u64(end.backing) ||
    !u64(end.supply)
  )
    return null
  const initial = start.backing * end.supply
  const change = Number(end.backing * start.supply - initial) / Number(initial)
  const rate = Math.expm1(Math.log1p(change) * ((365 * 86400) / seconds))
  return Number.isFinite(rate) ? rate : null
}
