import { execFileSync } from 'node:child_process'
import { existsSync, rmSync } from 'node:fs'
import { join, relative } from 'node:path'

const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1']))
const target = metadata.target_directory
const build = metadata.build_directory ?? target

const action = process.argv[2]
if (action === 'clean-incremental') {
  const cache = join(build, 'debug', 'incremental')
  console.log(`Removing ${cache}`)
  rmSync(cache, { recursive: true, force: true })
} else if (action === 'size' || action === 'check') {
  const budget = Number(process.env.WORMATION_TARGET_BUDGET_GIB ?? 20)
  if (!Number.isFinite(budget) || budget <= 0) {
    throw new Error('WORMATION_TARGET_BUDGET_GIB must be a positive number')
  }

  // One du pass counts hard-linked binaries only once.
  const sizes = new Map()
  if (existsSync(target)) {
    const output = execFileSync('du', ['-kd', '2', target], { encoding: 'utf8' })
    for (const line of output.trimEnd().split('\n')) {
      const [, kib, path] = line.match(/^(\d+)\s+(.+)$/)
      sizes.set(relative(target, path), Number(kib) / 1024 ** 2)
    }
  }
  const targetSize = sizes.get('') ?? 0
  let separateBuild = 0
  if (relative(target, build).startsWith('../') && existsSync(build)) {
    separateBuild = parseInt(execFileSync('du', ['-sk', build], { encoding: 'utf8' }), 10) / 1024 ** 2
  }
  const total = targetSize + separateBuild
  if (action === 'check' && total <= budget) process.exit(0)
  let other = targetSize
  console.log(target)
  for (const dir of ['debug/deps', 'debug/incremental', 'debug/build', 'release']) {
    const size = sizes.get(dir) ?? 0
    other -= size
    console.log(`${dir.padEnd(20)} ${size.toFixed(2)} GiB`)
  }
  console.log(`Other                ${other.toFixed(2)} GiB`)
  if (separateBuild) console.log(`Separate build dir   ${separateBuild.toFixed(2)} GiB (${build})`)
  console.log(`Total                ${total.toFixed(2)} GiB / ${budget} GiB`)
  if (total > budget) {
    console.warn('Over budget. Stop builds before running just clean-incremental or just clean-workspace.')
    if (action === 'check') process.exitCode = 1
  }
}
