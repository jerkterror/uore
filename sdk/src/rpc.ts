import { address, getAddressDecoder } from '@solana/addresses'
import { PROGRAM, LOADER, TOKEN, NATIVE, poolAddresses } from './instructions.js'
import { check, readState, type PoolView } from './state.js'

export const ORE_SLOT = 477_546_227n
const CLOCK = 'SysvarC1ock11111111111111111111111111111111'
const SYSVAR = 'Sysvar1111111111111111111111111111111111111'
const SYSTEM = '11111111111111111111111111111111'
const HEADER = 45

export interface ReaderConfig {
  endpoint: string
  /** Full genesis hash of the intended ledger, supplied independently of the RPC. */
  genesisHash: string
  /** The local SBF image for the chosen build. */
  reviewedProgram: Uint8Array
  /** Compile-time ownership limit of that same build. */
  capacityBps: 250 | 500
}

interface Account {
  data: [string, string]
  owner: string
  executable: boolean
}

function bytes(account: Account | null | undefined, owner: string, executable = false) {
  check(
    account &&
      account.owner === owner &&
      account.executable === executable &&
      Array.isArray(account.data) &&
      account.data[1] === 'base64' &&
      typeof account.data[0] === 'string',
    'Missing or invalid Solana account',
  )
  return new DataView(Uint8Array.from(atob(account.data[0]), (c) => c.charCodeAt(0)).buffer)
}

function programData(account: Account | null | undefined) {
  const data = bytes(account, LOADER)
  check(data.byteLength > HEADER && data.getUint32(0, true) === 3, 'Invalid ProgramData')
  return data
}

/** Read-only confirmed RPC. Pin the deployment before returning any prices. */
export function createPoolReader({ endpoint, genesisHash, reviewedProgram, capacityBps }: ReaderConfig) {
  const url = new URL(endpoint)
  check(
    url.protocol === 'https:' ||
      (url.protocol === 'http:' && ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname)),
    'Use HTTPS or loopback',
  )
  address(genesisHash)
  check(capacityBps === 250 || capacityBps === 500, 'Unsupported capacity')
  const image = Uint8Array.from(reviewedProgram)
  check(
    [127, 69, 76, 70].every((b, i) => image[i] === b),
    'Expected a reviewed SBF image',
  )
  let header: Uint8Array | undefined
  let floor = 0
  let sequence = 0

  async function rpc(method: string, params: unknown[]) {
    const id = ++sequence
    const response = await fetch(url, {
      method: 'POST',
      redirect: 'error',
      cache: 'no-store',
      credentials: 'omit',
      signal: AbortSignal.timeout(15_000),
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id, method, params }),
    })
    check(response.ok, 'RPC request failed')
    const reply = await response.json()
    check(
      reply?.jsonrpc === '2.0' && reply.id === id && !reply.error && reply.result != null,
      'Invalid RPC response',
    )
    return reply.result
  }

  async function accounts(keys: readonly string[], minimum: number, sliced: boolean) {
    const { value, context } = await rpc('getMultipleAccounts', [
      keys,
      {
        encoding: 'base64',
        commitment: 'confirmed',
        minContextSlot: minimum,
        ...(sliced && { dataSlice: { offset: 0, length: 4096 } }),
      },
    ])
    check(
      Array.isArray(value) &&
        value.length === keys.length &&
        Number.isSafeInteger(context?.slot) &&
        context.slot >= Math.max(floor, minimum),
      'Stale or incomplete account read',
    )
    return { data: value as (Account | null)[], slot: context.slot as number }
  }

  return async function readPool(minSlot = 0): Promise<PoolView> {
    check(Number.isSafeInteger(minSlot) && minSlot >= 0, 'Invalid slot')
    const v = await poolAddresses()
    check((await rpc('getGenesisHash', [])) === genesisHash, 'Wrong ledger')
    if (!header) {
      const { data, slot } = await accounts([PROGRAM, v.programData], Math.max(minSlot, floor), false)
      const program = bytes(data[0], LOADER, true)
      check(
        program.byteLength === 36 &&
          program.getUint32(0, true) === 2 &&
          getAddressDecoder().decode(new Uint8Array(program.buffer, 4, 32)) === v.programData,
        'Unexpected executable',
      )
      const reviewed = new Uint8Array(programData(data[1]).buffer)
      check(
        reviewed.length >= HEADER + image.length &&
          image.every((b, i) => b === reviewed[HEADER + i]) &&
          reviewed.subarray(HEADER + image.length).every((b) => !b),
        'Unreviewed program image',
      )
      header = reviewed.slice(0, HEADER)
      floor = slot
    }

    const { data, slot } = await accounts(
      [v.programData, v.oreData, CLOCK, v.protocol, v.mint, v.board, v.miner, v.treasury],
      Math.max(floor, minSlot),
      true,
    )
    const wrapper = programData(data[0])
    check(
      header.every((b, i) => wrapper.getUint8(i) === b),
      'Wrapper changed, review again',
    )
    check(programData(data[1]).getBigUint64(4, true) === ORE_SLOT, 'Unreviewed ORE deployment')
    const clock = bytes(data[2], SYSVAR)
    check(clock.byteLength === 40 && clock.getBigUint64(0, true) === BigInt(slot), 'Clock and bank disagree')
    const observedAt = Number(clock.getBigInt64(32, true))
    check(
      Number.isSafeInteger(observedAt) && Math.abs(Date.now() / 1000 - observedAt) <= 60,
      'Stale clock or local clock skew',
    )
    const empty = data[6] === null || (data[6]?.owner === SYSTEM && !bytes(data[6], SYSTEM).byteLength)
    const pool = await readState(
      {
        protocol: bytes(data[3], PROGRAM),
        mint: bytes(data[4], TOKEN),
        board: bytes(data[5], NATIVE),
        miner: empty ? null : bytes(data[6], NATIVE),
        treasury: bytes(data[7], NATIVE),
      },
      slot,
      observedAt,
      capacityBps,
    )
    check(slot >= floor, 'A newer read has completed')
    floor = slot
    return pool
  }
}
