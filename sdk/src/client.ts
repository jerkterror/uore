import {
  bookingWindow,
  capacityOpen,
  DEFAULT_EPOCHS,
  LAST_EPOCH,
  netBacking,
  planMining,
  quoteRedemption,
  ROUNDS_PER_DAY,
} from './pool.js'
import { HISTORY_DAYS, type Position } from './position.js'
import { ORE, u64 } from './units.js'
import type { Observation, Pool, Window } from './pool.js'

export interface Snapshot extends Pool, Window {
  /** Account context, included with every write so a refresh cannot change a reviewed action. */
  revision: string
  owner: string
  /** Native ORE round IDs per mining day, from the matching program build. */
  roundsPerEpoch: number
  sol: bigint
  shares: bigint
  ore: bigint
  principal: bigint
  rewards: bigint
  refund: bigint
  receiptRent: bigint
  walletFloor: bigint
  redemptionFee: bigint
  activeWeight: bigint
  rewardVault: bigint
  observedAt: number
  previous: Observation | null
  /** Only populated by adapters with wallet-specific receipt and value history. */
  position?: Position
}

export type Intent =
  | { action: 'mine'; ids: number[]; perEpoch: bigint }
  | { action: 'redeem'; bps: number; maxBurn: bigint; minOutput: bigint; fee: bigint }
  | { action: 'collect' }

/** Adapters own preflight, signatures and submission. This SDK never holds private keys. */
export interface Transport {
  read(): Promise<Snapshot>
  submit(revision: string, intent: Intent): Promise<Snapshot>
}

/** Keep the wallet rent floor and enough SOL for one redemption. */
export function maximumPerEpoch(state: Snapshot, epochs: number) {
  if (!Number.isInteger(epochs) || epochs < 1 || epochs > bookingWindow(state).available) return 0n
  const available = u64(state.sol) - u64(state.walletFloor) - u64(state.redemptionFee)
  const perEpoch = available / BigInt(epochs) - u64(state.receiptRent)
  return perEpoch > 0n ? perEpoch : 0n
}

/** Public participants can only book after the permanent reserve has been established. */
export function miningRestriction(state: Snapshot) {
  if (!bookingWindow(state).available) return 'Mining closed'
  if (state.locked !== ORE) return 'Waiting for bootstrap'
  if (!capacityOpen(state)) return 'Mining at capacity'
  return null
}

/** Consecutive IDs only. A commitment cannot be modified once accepted. */
export function miningIntent(state: Snapshot, perEpoch: bigint, epochs = DEFAULT_EPOCHS) {
  const reason = miningRestriction(state)
  if (reason) throw new RangeError(reason)
  const { ids, total } = planMining(state, perEpoch, epochs)
  const rent = u64(u64(state.receiptRent) * BigInt(epochs))
  if (perEpoch > maximumPerEpoch(state, epochs)) throw new RangeError('Insufficient SOL')
  return { intent: { action: 'mine' as const, ids, perEpoch }, total, rent }
}

export function redemptionIntent(state: Snapshot, amount: bigint) {
  if (amount > u64(state.shares)) throw new RangeError('Insufficient liquORE')
  if (u64(state.sol) < u64(state.walletFloor) + u64(state.redemptionFee))
    throw new RangeError('Insufficient SOL for fee')
  const quote = quoteRedemption(state, amount)
  const intent = {
    action: 'redeem' as const,
    bps: quote.bps,
    maxBurn: quote.burn,
    minOutput: quote.received,
    fee: state.redemptionFee,
  }
  return { intent, quote }
}

export function hasPayout({ principal, rewards, refund }: Snapshot) {
  return principal > 0n || rewards > 0n || refund > 0n
}

export function createClient(transport: Transport) {
  return {
    read: () => transport.read(),
    mine(state: Snapshot, perEpoch: bigint, count = DEFAULT_EPOCHS) {
      const { intent } = miningIntent(state, perEpoch, count)
      return transport.submit(state.revision, intent)
    },
    redeem(state: Snapshot, amount: bigint) {
      const { intent } = redemptionIntent(state, amount)
      return transport.submit(state.revision, intent)
    },
    collect(state: Snapshot) {
      if (!hasPayout(state)) throw new RangeError('Nothing to collect')
      return transport.submit(state.revision, { action: 'collect' })
    },
  }
}

// JSON boundary shared by browsers and local adapters. Never parse a token amount as a JS number.
const amounts = [
  'sol',
  'shares',
  'ore',
  'refund',
  'principal',
  'rewards',
  'receiptRent',
  'walletFloor',
  'redemptionFee',
  'activeWeight',
  'rewardVault',
  'unrefined',
  'refined',
  'globalUnrefined',
  'supply',
  'locked',
] as const

function raw(value: unknown): bigint {
  if (typeof value !== 'string' || !/^\d{1,20}$/.test(value))
    throw new TypeError('Expected an unsigned decimal string')
  return u64(BigInt(value))
}

function decodePosition(p: Position, current: number, now: number): Position {
  const { days, nextExpiry, finalExpiry, history } = p
  if (
    !Array.isArray(days) ||
    days.length > LAST_EPOCH ||
    !Array.isArray(history) ||
    history.length > HISTORY_DAYS ||
    (nextExpiry === null) !== (finalExpiry === null) ||
    (nextExpiry !== null &&
      finalExpiry !== null &&
      (!Number.isSafeInteger(nextExpiry) ||
        !Number.isSafeInteger(finalExpiry) ||
        nextExpiry <= now ||
        nextExpiry > finalExpiry))
  )
    throw new TypeError('Invalid wallet position')
  const seen = new Set<number>()
  return {
    nextExpiry,
    finalExpiry,
    days: days
      .map((day) => {
        const { id, status } = day
        if (
          !Number.isSafeInteger(id) ||
          id < 1 ||
          id > LAST_EPOCH ||
          seen.has(id) ||
          !['scheduled', 'current', 'settling', 'complete', 'skipped', 'recovery'].includes(status) ||
          (status === 'current' && id !== current) ||
          (status === 'scheduled' && id <= current) ||
          (status === 'settling' && id >= current)
        )
          throw new TypeError('Invalid mining receipt')
        const committed = raw(day.committed)
        if (!committed) throw new TypeError('Empty mining receipt')
        seen.add(id)
        return {
          id,
          status,
          committed,
          principalCollected: raw(day.principalCollected),
          bonusCollected: raw(day.bonusCollected),
        }
      })
      .sort((a, b) => a.id - b.id),
    history: history.map((day) => {
      if (!Number.isSafeInteger(day.timestamp) || day.timestamp >= now)
        throw new TypeError('Invalid wallet history')
      return {
        timestamp: day.timestamp,
        opening: raw(day.opening),
        closing: raw(day.closing),
        bonus: raw(day.bonus),
      }
    }),
  }
}

export function decodeSnapshot(value: unknown): Snapshot {
  if (!value || typeof value !== 'object') throw new TypeError('Missing snapshot')
  const s = { ...value } as Snapshot
  for (const field of amounts) s[field] = raw(s[field])
  if (
    typeof s.owner !== 'string' ||
    !s.owner ||
    typeof s.revision !== 'string' ||
    !s.revision ||
    s.roundsPerEpoch !== ROUNDS_PER_DAY ||
    !Number.isSafeInteger(s.observedAt) ||
    s.rewards > s.rewardVault ||
    s.shares + s.locked + s.rewardVault + s.principal > s.supply
  )
    throw new TypeError('Inconsistent snapshot')
  if (s.previous !== null) {
    const { backing, supply, timestamp } = s.previous
    if (!Number.isSafeInteger(timestamp) || timestamp >= s.observedAt) throw new TypeError('Invalid history')
    s.previous = { backing: raw(backing), supply: raw(supply), timestamp }
  }
  bookingWindow(s)
  capacityOpen(s)
  if (s.position !== undefined) s.position = decodePosition(s.position, s.current, s.observedAt)
  return s
}

export function observation(snapshot: Snapshot): Observation {
  return { backing: netBacking(snapshot), supply: snapshot.supply, timestamp: snapshot.observedAt }
}
