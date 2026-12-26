// What a workflow can use. Everything that leaves the script goes through `host`, as text.
(function (host, load, total, maxItems) {
  'use strict'
  const { stringify, parse } = JSON
  const waiting = new Map()
  let spent = 0

  // Rounds that repeat a script have to go the same way again.
  const never = (what, instead) => () => {
    throw new Error(`${what} gives something else each time, and the workflow could not be continued later. ${instead}`)
  }
  const now = never('The current time', 'Pass the time in through args.')
  const RealDate = Date
  const FixedDate = new Proxy(RealDate, {
    apply: now,
    construct: (target, args) => (args.length ? Reflect.construct(target, args) : now()),
    get: (target, key) => (key === 'now' ? now : Reflect.get(target, key)),
  })
  RealDate.prototype.constructor = FixedDate
  globalThis.Date = FixedDate
  Math.random = never('A random number', 'Use the index of the item instead.')

  const send = (kind, payload) => {
    const answer = parse(host(kind, stringify(payload)))
    if (answer.error !== undefined) throw new Error(answer.error)
    return answer.id
  }
  // Settled later by its number. The error is made now, since only now it is known which line asked.
  const ask = (kind, payload) => {
    try {
      const id = send(kind, payload())
      const error = new Error('')
      return new Promise((yes, no) => waiting.set(id, { yes, no, error }))
    } catch (e) {
      return Promise.reject(e)
    }
  }
  const settle = (id, ok, json, spentNow) => {
    const { yes, no, error } = waiting.get(id)
    waiting.delete(id)
    spent = spentNow
    if (ok) return yes(parse(json))
    error.message = parse(json)
    no(error)
  }

  const text = (value) => {
    if (typeof value === 'string') return value
    if (value instanceof Error) return String(value)
    try {
      return stringify(value) ?? String(value)
    } catch {
      return String(value)
    }
  }
  const describe = (e) => {
    const isError = e !== null && typeof e === 'object' && 'message' in e
    const named = isError && e.name && e.name !== 'Error'
    return {
      message: isError ? (named ? `${e.name}: ${e.message}` : String(e.message)) : text(e),
      stack: isError ? String(e.stack ?? '') : '',
    }
  }
  const list = (items, what) => {
    if (!Array.isArray(items)) throw new TypeError(`${what} needs a list first, not ${items === null ? 'null' : typeof items}`)
    if (items.length > maxItems) throw new RangeError(`${what} takes ${maxItems} items at most, and got ${items.length}`)
    return items
  }
  const attempt = async (work) => {
    try {
      return await work()
    } catch (e) {
      send('caught', describe(e))
      return null
    }
  }

  const parallel = async (thunks) => {
    list(thunks, 'parallel()').forEach((thunk) => {
      if (typeof thunk !== 'function') {
        throw new TypeError('parallel() takes functions: write () => agent(…) instead of agent(…)')
      }
    })
    return Promise.all(thunks.map((thunk) => attempt(thunk)))
  }
  const pipeline = async (items, ...stages) => {
    list(items, 'pipeline()')
    stages.forEach((stage) => {
      if (typeof stage !== 'function') throw new TypeError('the stages of pipeline() have to be functions')
    })
    return Promise.all(
      Array.from(items, (item, index) =>
        attempt(async () => {
          let result = item
          for (const stage of stages) result = await stage(result, item, index)
          return result
        }),
      ),
    )
  }
  const budget = Object.freeze({
    total,
    spent: () => spent,
    remaining: () => (total === null ? Infinity : Math.max(0, total - spent)),
  })

  const copy = (value) => (value === undefined ? undefined : parse(stringify(value)))
  const start = async (make, inside, args) => {
    let current = null
    const phase = (title) => {
      current = String(title)
      send('phase', { title: current, inside })
    }
    const log = (...what) => send('log', { text: what.map(text).join(' '), inside })
    const agent = (prompt, opts = {}) =>
      ask('agent', () => {
        if (typeof prompt !== 'string') throw new TypeError(`the prompt of agent() has to be text, not ${typeof prompt}`)
        if (opts === null || typeof opts !== 'object') throw new TypeError('the second value of agent() has to be an object')
        return { prompt, opts, phase: current, inside }
      })
    const join = (branch) => ask('join', () => ({ branch: String(branch) }))
    const workflow = async (which, childArgs) => {
      if (inside !== null) throw new Error('a workflow started by another one cannot start a third')
      const path = typeof which === 'object' && which !== null ? which.scriptPath : undefined
      const child = load(path === undefined ? String(which) : String(path), path !== undefined)
      return start(child.make, child.name, copy(childArgs))
    }
    const console = Object.freeze({ log, info: log, warn: log, error: log, debug: log })
    const run = make(agent, parallel, pipeline, phase, log, budget, workflow, join, console, args)
    return run()
  }
  const main = (make, args) =>
    start(make, null, args)
      .then((result) => void send('end', { result: result === undefined ? null : result }))
      .catch((e) => void send('fail', describe(e)))
  return [main, settle]
})
