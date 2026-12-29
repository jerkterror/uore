import type { Snapshot } from './client.js'
import { capacityOpen, netBacking } from './pool.js'
import { u64 } from './units.js'

export const HISTORY_DAYS = 30
export const DAY_SECONDS = 86_400

export interface MiningDay {
  id: number
  status: 'scheduled' | 'current' | 'settling' | 'complete' | 'skipped' | 'recovery'
  committed: bigint
  principalCollected: bigint
  bonusCollected: bigint
}

/** Opening ORE value, flow-adjusted close, and new bonuses valued when funded. */
export interface WalletDay {
  timestamp: number
  opening: bigint
  closing: bigint
  bonus: bigint
}

export interface Position {
  days: MiningDay[]
  nextExpiry: number | null
  finalExpiry: number | null
  history: WalletDay[]
}

/** Time-weighted daily returns. A gap or a day without capital makes APY unavailable. */
export function walletYield(history: readonly WalletDay[], now: number) {
  if (history.length !== HISTORY_DAYS) return null
  let base = 0
  let total = 0
  let earned = 0n
  for (const [i, day] of history.entries()) {
    if (day.timestamp !== now - (HISTORY_DAYS - i) * DAY_SECONDS) return null
    const opening = u64(day.opening)
    const closing = u64(day.closing)
    const bonus = u64(day.bonus)
    if (!opening || !closing) return null
    // Keep money in raw units. Convert only the ratios used to display rates.
    const gain = closing - opening
    base += Math.log1p(Number(gain) / Number(opening))
    total += Math.log1p(Number(gain + bonus) / Number(opening))
    earned += gain + bonus
  }
  const annualize = (logReturn: number) => Math.expm1(logReturn * (365 / HISTORY_DAYS))
  const holdingApy = annualize(base)
  const apy = annualize(total)
  if (!Number.isFinite(holdingApy) || !Number.isFinite(apy)) return null
  return { holdingApy, apy, earned }
}

function miningStatus(s: Snapshot, days: MiningDay[], current?: MiningDay, next?: MiningDay) {
  if (!days.length) return 'Idle'
  if (days.some((day) => day.status === 'recovery')) return 'Recovery'
  if (days.some((day) => day.status === 'settling')) return 'Settling'
  if (current) return capacityOpen(s) ? 'Active' : 'At capacity'
  if (next) return 'Scheduled'
  return days.every((day) => day.status === 'skipped') ? 'Skipped' : 'Complete'
}

/** Determine mining activity from receipts independently of the bonus earning window. */
export function walletOverview(s: Snapshot) {
  const owned = u64(s.shares + s.principal + s.rewards)
  const value = s.supply ? (owned * netBacking(s)) / s.supply : 0n
  const position = s.position
  if (!position) return { owned, value, performance: null, mining: null }
  const { days, nextExpiry, finalExpiry, history } = position
  const current = days.find((day) => day.status === 'current')
  const next = days.find((day) => day.status === 'scheduled')
  const remaining = (expiry: number | null) =>
    expiry === null ? 0 : Math.max(0, Math.ceil((expiry - s.observedAt) / DAY_SECONDS))
  return {
    owned,
    value,
    performance: walletYield(history, s.observedAt),
    mining: {
      status: miningStatus(s, days, current, next),
      current,
      next,
      count: days.length,
      committed: days.reduce((sum, day) => sum + day.committed, 0n),
      mined: days.reduce((sum, day) => sum + day.principalCollected, s.principal),
      bonuses: days.reduce((sum, day) => sum + day.bonusCollected, s.rewards),
      firstExpiryDays: remaining(nextExpiry),
      lastExpiryDays: remaining(finalExpiry),
    },
  }
}
