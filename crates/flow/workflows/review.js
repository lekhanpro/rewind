export const meta = {
  name: 'review',
  description: 'Review changes from several sides and report only what holds up',
  whenToUse: 'The user wants a thorough review of a diff, a branch, files or the last changes. The input says what to review.',
  phases: [
    { title: 'Scope', detail: 'what changed, in parts that belong together' },
    { title: 'Find', detail: 'several reviewers, each with one kind of problem in mind' },
    { title: 'Check', detail: 'others try to prove each finding wrong' },
  ],
}
const MAX_PARTS = 6
const text = { type: 'string' }
const object = properties => ({ type: 'object', required: Object.keys(properties), properties })
const list = items => ({ type: 'array', items })

const target = typeof args === 'string' && args.trim() ? args.trim() : args ? JSON.stringify(args) : 'the changes in this project that are not committed yet, or the last commit when there are none'

phase('Scope')
const scope = await agent(
  `We are about to review: ${target}

Find out what exactly that is, with git where it helps. Change nothing. Split it into at most ${MAX_PARTS} parts that can be reviewed on their own; one part is right for a small change. For each part give a name, its files, how to see what changed in them (a command, or lines), and in one or two sentences what the change is meant to do. Leave out generated files, lock files and vendored code, and name them in left_out.`,
  { label: 'scope', keep: false, schema: object({ parts: list(object({ name: text, files: list(text), how_to_see: text, purpose: text })), left_out: list(text) }) },
)
if (!scope?.parts.length) return { findings: [], note: 'There was nothing to review.' }
const parts = scope.parts.slice(0, MAX_PARTS)
if (scope.parts.length > parts.length) log(`Not reviewed: ${scope.parts.slice(MAX_PARTS).map(p => p.name).join(', ')}`)
if (scope.left_out.length) log(`Left out: ${scope.left_out.join(', ')}`)

const SIDES = [
  ['correctness', 'Logic that gives wrong results, cases that were not thought of (empty, missing, very large, at the same time), errors that are swallowed, resources that are never freed, and callers elsewhere in the project that the change breaks.'],
  ['security', 'Input from outside that reaches a command, query, path, page or format string unchecked; missing checks of who may do something; secrets in code or logs; unsafe defaults. Only what somebody could really use.'],
  ['design', 'Code that does again what the project already has, needless complexity, names or comments that mislead, missing or empty tests for the changed behaviour, and breaks with how the surrounding code does things. Only what is worth changing.'],
]
const FINDINGS = object({
  findings: list(object({ file: text, line: { type: 'integer' }, severity: { enum: ['high', 'medium', 'low'] }, problem: text, proof: text, fix: text })),
})
const VERDICTS = object({ verdicts: list(object({ number: { type: 'integer' }, real: { type: 'boolean' }, why: text })) })

const work = parts.flatMap(part => SIDES.map(([side, about]) => ({ part, side, about })))
const checked = await pipeline(
  work,
  ({ part, side, about }) => agent(
    `Review one part of a change for one kind of problem: ${side}.
${about}

Part: ${part.name}
Files: ${part.files.join(', ')}
See what changed: ${part.how_to_see}
Meant to do: ${part.purpose}

Read the changed code and whatever around it is needed to be sure. Report only problems that this change brings in or makes worse. For each: file, line, severity, the problem in one sentence, as proof the exact input or state and what then goes wrong, and the smallest fix. No praise, no style, no guesses. An empty list is a good answer.`,
    { label: `${side}: ${part.name}`, phase: 'Find', keep: false, schema: FINDINGS },
  ),
  // One agent checks all findings of a reviewer, which costs far less than one for each.
  async (found, { part, side }) => {
    const findings = found ? found.findings : null
    if (!findings) return { missed: `${side}: ${part.name}`, findings: [] }
    if (!findings.length) return { findings: [] }
    const answer = await agent(
      `Another reviewer reported these problems. For each one, try to prove it wrong: read the code, follow the callers, and where you can, run it or write a short test. Say real: true only for what you could not refute, and why in one sentence. Give one verdict for every number.

See what changed: ${part.how_to_see}

${findings.map((f, i) => `${i}. ${f.file}:${f.line} [${f.severity}] ${f.problem}\n   Proof: ${f.proof}`).join('\n')}`,
      { label: `check ${side}: ${part.name}`, phase: 'Check', keep: false, schema: VERDICTS },
    ).catch(() => null)
    return {
      findings: findings.map((f, i) => {
        const verdict = answer?.verdicts.find(v => v.number === i)
        return { ...f, side, state: verdict ? (verdict.real ? 'confirmed' : 'refuted') : 'unchecked', why: verdict?.why ?? '' }
      }),
    }
  },
)
const all = checked.filter(Boolean)
const missed = work.filter((_, i) => !checked[i]).map(w => `${w.side}: ${w.part.name}`).concat(all.map(r => r.missed).filter(Boolean))
if (missed.length) log(`Not reviewed because an agent failed: ${missed.join(', ')}`)

// Two sides can report the same place.
const order = { high: 0, medium: 1, low: 2 }
const seen = new Map()
for (const f of all.flatMap(r => r.findings).filter(f => f.state !== 'refuted')) {
  const key = `${f.file}:${f.line}`
  const same = seen.get(key)
  if (!same) seen.set(key, { ...f, also: [] })
  else same.also.push(`${f.side}: ${f.problem}`)
}
const findings = [...seen.values()].sort((a, b) => order[a.severity] - order[b.severity])
const refuted = all.flatMap(r => r.findings).filter(f => f.state === 'refuted').length
log(`${findings.length} findings hold up, ${refuted} were refuted`)
return { findings, refuted, not_reviewed: missed, left_out: scope.left_out }
