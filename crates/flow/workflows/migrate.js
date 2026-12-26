export const meta = {
  name: 'migrate',
  description: 'Make the same change in many files, check each one and then the whole',
  whenToUse: 'A mechanical change across many files, such as another library, API, language version or pattern. The input says what is to become what.',
  phases: [
    { title: 'Plan', detail: 'every place, and the rules that hold for all' },
    { title: 'Change', detail: 'one agent for each group of files, each in its own copy' },
    { title: 'Check', detail: 'another one reads each change and repairs it' },
    { title: 'Whole', detail: 'build, tests and leftovers, up to three rounds' },
  ],
}
const ROUNDS = 3
const text = { type: 'string' }
const yes = { type: 'boolean' }
const object = properties => ({ type: 'object', required: Object.keys(properties), properties })
const list = items => ({ type: 'array', items })

const goal = typeof args === 'string' ? args.trim() : args ? JSON.stringify(args) : ''
if (!goal) throw new Error('Say what to migrate, for example: /migrate from moment to date-fns in src')

phase('Plan')
const plan = await agent(
  `We want to make this change in the whole project: ${goal}

Prepare it, but do not make it yet.
1. Search for every file it concerns, in more than one way: imports, names, configuration, tests, documentation. Do not rely on one search.
2. Make groups of files that have to change together. A file is in exactly one group. Up to about 5 small files in a group, large ones alone.
3. Files that many groups would have to touch (package manifests, shared types, a common helper) go into shared, not into a group.
4. Write the rules every agent follows: what becomes what, with one short example from this project, what stays as it is, and special cases you saw.
5. Find the commands that build and test the project, and run them once to know how they do now.`,
  {
    label: 'plan',
    schema: object({
      rules: text,
      groups: list(object({ name: text, files: list(text), notes: text })),
      shared: object({ files: list(text), what: text }),
      check_command: text,
      check_now: text,
      search_for_leftovers: text,
    }),
  },
)
if (!plan) throw new Error('The plan could not be made, so nothing was changed.')
if (!plan.groups.length && !plan.shared.files.length) return { note: 'Nothing in this project needs this change.', rules: plan.rules }

// A file in two groups would end in a conflict.
const taken = new Set(plan.shared.files)
const groups = plan.groups
  .map(g => ({ ...g, files: g.files.filter(f => !taken.has(f) && taken.add(f)) }))
  .filter(g => g.files.length)
log(`${taken.size} files in ${groups.length} groups. Before the change: ${plan.check_now}`)

const RULES = `The change: ${goal}\n\nRules for all:\n${plan.rules}`
if (plan.shared.files.length) {
  phase('Change')
  await agent(
    `${RULES}

You prepare the files that all others need: ${plan.shared.files.join(', ')}
What to do there: ${plan.shared.what}
Others change the remaining files after you, so what they still use has to go on working. Change only these files.`,
    { label: 'shared files', schema: object({ done: yes, note: text }) },
  )
}

const RESULT = object({ done: yes, note: text })
const results = await pipeline(
  groups,
  g => agent(
    `${RULES}

Your files: ${g.files.join(', ')}
${g.notes}

Make the change in these files and only these; others work on the rest at the same time. Keep behaviour, formatting and comments. Do not change tests so that they pass; adapt them only where the rules say so. If a file does not need the change, or you cannot do it safely, leave it and say why. done is false if anything is left.`,
    { label: g.name, phase: 'Change', schema: RESULT },
  ),
  (made, g) => made && agent(
    `${RULES}

Another agent has just made this change in: ${g.files.join(', ')}
It said: ${made.note}

Read each file as it is now and compare it with what it was (git diff). Look for places that were missed, behaviour that changed, and code left over. Repair what you find, in these files only. Where the project allows it, check these files alone, for example with the tests that belong to them. done is true when they are right now.`,
    { label: `check ${g.name}`, phase: 'Check', schema: RESULT },
  ),
)
const open = groups.map((g, i) => ({ group: g.name, files: g.files, why: results[i] ? results[i].note : 'An agent failed.', done: !!results[i]?.done })).filter(g => !g.done)
if (open.length) log(`Not finished: ${open.map(g => g.group).join(', ')}`)

phase('Whole')
const WHOLE = object({ passes: yes, repaired: list(text), problems: list(text) })
let whole = null
let last = ''
for (let round = 1; round <= ROUNDS; round++) {
  whole = await agent(
    `${RULES}

All files have been changed, by many agents. Now see to the whole (round ${round} of ${ROUNDS}).
1. Run: ${plan.check_command || 'what this project has for building and testing'}
   Before the change it said: ${plan.check_now}
2. Search for what was left: ${plan.search_for_leftovers}
3. Repair what this change broke or missed, at its cause. Never weaken or skip a test.
${open.length ? `Known to be unfinished: ${open.map(g => `${g.group} (${g.why})`).join('; ')}` : ''}
${last ? `Still wrong after the last round: ${last}` : ''}
passes is true only if you ran the check after your last edit, it is no worse than before the change, and nothing is left over. problems lists what is still wrong.`,
    { label: `whole, round ${round}`, schema: WHOLE },
  )
  if (!whole || whole.passes) break
  const now = whole.problems.join('; ')
  // The same problems again mean that another round would not help.
  if (now === last) break
  last = now
}
return {
  passes: whole ? whole.passes : false,
  files: taken.size,
  problems: whole ? whole.problems : ['The last check could not be made.'],
  unfinished: whole?.passes ? [] : open,
  rules: plan.rules,
}
