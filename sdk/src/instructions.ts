/** Solana Kit instructions. No keys, signing, automatic account funding or submission. */
import { address, getAddressEncoder, getProgramDerivedAddress, type Address } from '@solana/addresses'
import { AccountRole, type AccountMeta, type Instruction } from '@solana/instructions'
import type { Intent } from './client.js'
import { LAST_EPOCH, MAX_EPOCHS, MIN_COMMITMENT, type quoteRedemption } from './pool.js'
import { u64 } from './units.js'

export const PROGRAM = address('ARusD1bDr3TwcYe3Z8Mif3AQYiah3gLvUNCH6znUxX72')
export const NATIVE = address('oreV3EG1i9BEgiAJ8b177Z2S2rMarzak4NMv1kULvWv')
export const TOKEN = address('TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA')
export const LOADER = address('BPFLoaderUpgradeab1e11111111111111111111111')
const ORE_MINT = address('oreoU2P8bN6jkk3jbaiVxYnG1dCXcYxwhwyK9jSybcp')
const ENTROPY = address('3jSkUuYBoJzQPMEzTvkDFXCZUBksPamrVhrnHR9igu2X')
const ATA = address('ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL')
const SYSTEM = address('11111111111111111111111111111111')

function le64(n: bigint) {
  const buf = new Uint8Array(8)
  new DataView(buf.buffer).setBigUint64(0, u64(n), true)
  return buf
}

const key = (a: Address) => getAddressEncoder().encode(a)
async function pda(programAddress: Address, ...seeds: (string | ReturnType<typeof key> | Uint8Array)[]) {
  return (await getProgramDerivedAddress({ programAddress, seeds }))[0]
}
const ata = (owner: Address, mint: Address) => pda(ATA, key(owner), key(TOKEN), key(mint))

async function derivePool() {
  const authority = await pda(PROGRAM, 'miner_authority')
  const treasury = await pda(NATIVE, 'treasury')
  const mint = await pda(PROGRAM, 'mint')
  return Object.freeze({
    authority,
    treasury,
    mint,
    programData: await pda(LOADER, key(PROGRAM)),
    protocol: await pda(PROGRAM, 'protocol'),
    miner: await pda(NATIVE, 'miner', key(authority)),
    issuer: await pda(PROGRAM, 'mint_authority'),
    principalAuthority: await pda(PROGRAM, 'principal_authority'),
    rebateAuthority: await pda(PROGRAM, 'rebate_authority'),
    principal: await pda(PROGRAM, 'principal'),
    rebates: await pda(PROGRAM, 'rebates'),
    oreData: await pda(LOADER, key(NATIVE)),
    entropyData: await pda(LOADER, key(ENTROPY)),
    board: await pda(NATIVE, 'board'),
    config: await pda(NATIVE, 'config'),
    temporary: await ata(authority, ORE_MINT),
    treasuryTokens: await ata(treasury, ORE_MINT),
  })
}

let pool: ReturnType<typeof derivePool> | undefined
export function poolAddresses() {
  return (pool ??= derivePool())
}

export async function dayAddresses(owner: string, id: number) {
  if (!Number.isInteger(id) || id < 1 || id > LAST_EPOCH) throw new RangeError('Invalid mining day')
  const bytes = le64(BigInt(id))
  return {
    epoch: await pda(PROGRAM, 'epoch', bytes),
    budget: await pda(PROGRAM, 'epoch_sol', bytes),
    receipt: await pda(PROGRAM, 'receipt', bytes, key(address(owner))),
  }
}

const read = (address: Address) => ({ address, role: AccountRole.READONLY })
const write = (address: Address) => ({ address, role: AccountRole.WRITABLE })
const signer = (address: Address) => ({ address, role: AccountRole.READONLY_SIGNER })
const payer = (address: Address) => ({ address, role: AccountRole.WRITABLE_SIGNER })

function instruction(accounts: AccountMeta[], tag: number[], ...args: Uint8Array[]): Instruction {
  return { programAddress: PROGRAM, accounts, data: Uint8Array.of(...tag, ...args.flatMap((a) => [...a])) }
}

// Account order, permissions and Anchor discriminators are compared with Rust in test:rust.
function vault(v: Awaited<ReturnType<typeof poolAddresses>>) {
  return [
    read(v.oreData),
    write(v.protocol),
    write(v.authority),
    write(v.miner),
    write(v.treasury),
    read(v.issuer),
    write(v.mint),
    write(v.rebates),
    read(TOKEN),
  ]
}

/** Opening a missing day costs shared account rent. Request it explicitly. */
export async function initializeDayInstruction(owner: string, id: number) {
  const v = await poolAddresses()
  const d = await dayAddresses(owner, id)
  return instruction(
    [payer(address(owner)), read(v.protocol), read(v.board), write(d.epoch), write(d.budget), read(SYSTEM)],
    [19, 114, 86, 107, 206, 21, 45, 39],
    le64(BigInt(id)),
  )
}

/** One instruction per already initialized day. These are not transaction batches. */
export async function miningInstructions(owner: string, intent: Extract<Intent, { action: 'mine' }>) {
  const { perEpoch } = intent
  if (
    intent.action !== 'mine' ||
    !Array.isArray(intent.ids) ||
    !intent.ids.length ||
    intent.ids.length > MAX_EPOCHS ||
    u64(perEpoch) < MIN_COMMITMENT
  )
    throw new RangeError('Invalid commitment')
  const ids = [...intent.ids]
  if (ids.some((id, i) => !Number.isInteger(id) || id !== ids[0]! + i))
    throw new RangeError('Mining days must be consecutive')
  u64(perEpoch * BigInt(ids.length))
  const user = address(owner)
  return Promise.all(
    ids.map(async (id) => {
      const d = await dayAddresses(owner, id)
      const v = await poolAddresses()
      return instruction(
        [
          payer(user),
          write(v.protocol),
          read(v.oreData),
          read(v.entropyData),
          read(v.config),
          read(v.miner),
          read(v.treasury),
          read(v.board),
          write(d.epoch),
          write(d.budget),
          write(d.receipt),
          read(SYSTEM),
        ],
        [69, 154, 84, 184, 184, 64, 38, 43],
        le64(perEpoch),
      )
    }),
  )
}

export async function collectInstruction(
  owner: string,
  id: number,
  part: 'all' | 'principal' | 'rewards' = 'all',
) {
  if (!['all', 'principal', 'rewards'].includes(part)) throw new RangeError('Invalid collection')
  const v = await poolAddresses()
  const d = await dayAddresses(owner, id)
  const user = address(owner)
  return instruction(
    [
      signer(user),
      read(v.protocol),
      write(d.epoch),
      write(d.receipt),
      read(v.mint),
      write(await ata(user, v.mint)),
      read(v.principalAuthority),
      read(v.rebateAuthority),
      write(v.principal),
      write(v.rebates),
      read(TOKEN),
    ],
    [208, 47, 194, 155, 17, 98, 82, 236],
    Uint8Array.of(Number(part !== 'rewards'), Number(part !== 'principal')),
  )
}

export async function refundInstruction(owner: string, id: number) {
  const d = await dayAddresses(owner, id)
  return instruction(
    [write(address(owner)), write(d.epoch), write(d.budget), write(d.receipt), read(SYSTEM)],
    [79, 83, 6, 173, 51, 174, 186, 93],
  )
}

export async function syncRewardsInstruction() {
  return instruction(vault(await poolAddresses()), [18, 47, 240, 255, 79, 191, 165, 54])
}

export async function redeemInstruction(
  owner: string,
  quote: ReturnType<typeof quoteRedemption>,
  expirySlot: bigint,
) {
  const { bps, burn, received } = quote
  if (!Number.isInteger(bps) || bps < 1 || bps > 10_000 || !u64(burn) || !u64(received) || !u64(expirySlot))
    throw new RangeError('Invalid redemption limits')
  const v = await poolAddresses()
  const holder = address(owner)
  return instruction(
    [
      ...vault(v),
      signer(holder),
      write(await ata(holder, v.mint)),
      write(await ata(holder, ORE_MINT)),
      write(v.board),
      write(ORE_MINT),
      write(v.temporary),
      write(v.treasuryTokens),
      read(NATIVE),
      read(ATA),
      read(SYSTEM),
    ],
    [184, 12, 86, 149, 70, 196, 97, 225],
    Uint8Array.of(bps & 255, bps >> 8),
    le64(burn),
    le64(received),
    le64(expirySlot),
  )
}
