export const SOL = 1_000_000_000n
export const ORE = 100_000_000_000n
export const MAX_U64 = (1n << 64n) - 1n

export function u64(amount: bigint): bigint {
  if (typeof amount !== 'bigint' || amount < 0n || amount > MAX_U64)
    throw new RangeError('Amount outside u64')
  return amount
}

/** Decimal input only. Reject unwanted precision rather than rounding a commitment. */
export function parseUnits(value: string, unit: typeof SOL | typeof ORE): bigint {
  const decimals = unit.toString().length - 1
  const text = value.trim()
  if (text.length > 32 || !/^(?:\d+\.?\d*|\.\d+)$/.test(text)) throw new RangeError('Invalid amount')
  const [whole = '', fraction = ''] = text.split('.')
  if (fraction.length > decimals) throw new RangeError('Too many decimals')
  return u64(BigInt(whole + fraction.padEnd(decimals, '0')))
}

/** Exact round trip, including a single atom. No thousands separators. */
export function formatUnits(amount: bigint, unit: typeof SOL | typeof ORE): string {
  u64(amount)
  const fraction = (amount % unit)
    .toString()
    .padStart(unit.toString().length - 1, '0')
    .replace(/0+$/, '')
  return (amount / unit).toString() + (fraction && '.' + fraction)
}
