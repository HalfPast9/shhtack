import type { AgentInfo, EngineInterface, Register } from 'claude-code'

type Style = { color?: string; backgroundColor?: string; bold?: boolean; dimColor?: boolean; italic?: boolean; underline?: boolean; inverse?: boolean }
type Cell = { ch: string; style: Style; seg: string | null; run?: string }
type Card = { seg: string; lines: string[]; color?: string }
type Bar = { rows: Cell[][]; cards: Card[] }

const ACCENT = 'claude'
const REFRESH_MS = 5000
const AGENT_BADGE = 61

const CATEGORIES: Record<string, string> = {
  mcp: 'MCP tool definitions loaded into every request',
  tools: 'built-in tool definitions (Bash, Read, Edit, …)',
  sys: 'the system prompt',
  skills: 'skill descriptions the model can pick from',
  mem: 'memory files: CLAUDE.md, rules, MEMORY.md',
  other: 'agent types and MCP server instructions',
  msgs: 'this conversation: your prompts, replies, tool results',
  buf: 'autocompact buffer, held back so compaction has room',
  free: 'room left before autocompact kicks in',
}

const USAGE = [
  { name: 'in', key: 'input_tokens', color: 75, about: 'input tokens sent without the cache' },
  { name: 'cached', key: 'cache_read_input_tokens', color: 43, about: 'input tokens read from the prompt cache' },
  { name: 'written', key: 'cache_creation_input_tokens', color: 220, about: 'input tokens written to the prompt cache' },
  { name: 'out', key: 'output_tokens', color: 209, about: 'output tokens the agent generated' },
] as const

const BASE16 = [
  '#000000', '#cd0000', '#00cd00', '#cdcd00', '#0000ee', '#cd00cd', '#00cdcd', '#e5e5e5',
  '#7f7f7f', '#ff0000', '#00ff00', '#ffff00', '#5c5cff', '#ff00ff', '#00ffff', '#ffffff',
]
const hex = (n: number) => Math.min(255, Math.max(0, n)).toString(16).padStart(2, '0')
function xterm(n: number): string | undefined {
  if (n > 255) return undefined
  if (n < 16) return BASE16[n] ?? '#ffffff'
  if (n >= 232) {
    const v = 8 + 10 * (n - 232)
    return `#${hex(v)}${hex(v)}${hex(v)}`
  }
  const lv = [0, 95, 135, 175, 215, 255]
  const i = n - 16
  return `#${hex(lv[Math.floor(i / 36)] ?? 0)}${hex(lv[Math.floor(i / 6) % 6] ?? 0)}${hex(lv[i % 6] ?? 0)}`
}

function applySgr(style: Style, params: number[]): Style {
  let s = { ...style }
  for (let i = 0; i < params.length; i++) {
    const p = params[i] ?? 0
    if (p === 0) s = {}
    else if (p === 1) s.bold = true
    else if (p === 2) s.dimColor = true
    else if (p === 22) s = { ...s, bold: false, dimColor: false }
    else if (p === 3) s.italic = true
    else if (p === 4) s.underline = true
    else if (p === 7) s.inverse = true
    else if (p === 23) delete s.italic
    else if (p === 24) delete s.underline
    else if (p === 27) delete s.inverse
    else if (p === 39) delete s.color
    else if (p === 49) delete s.backgroundColor
    else if (p >= 30 && p <= 37) s.color = xterm(p - 30)
    else if (p >= 90 && p <= 97) s.color = xterm(p - 90 + 8)
    else if (p >= 40 && p <= 47) s.backgroundColor = xterm(p - 40)
    else if (p >= 100 && p <= 107) s.backgroundColor = xterm(p - 100 + 8)
    else if (p === 58) i += params[i + 1] === 5 ? 2 : params[i + 1] === 2 ? 4 : 0
    else if (p === 38 || p === 48) {
      const key = p === 38 ? 'color' : 'backgroundColor'
      if (params[i + 1] === 5) {
        s[key] = xterm(params[i + 2] ?? 0)
        i += 2
      } else if (params[i + 1] === 2) {
        s[key] = `#${hex(params[i + 2] ?? 0)}${hex(params[i + 3] ?? 0)}${hex(params[i + 4] ?? 0)}`
        i += 4
      }
    }
  }
  return s
}

function styledCells(line: string): Cell[] {
  const out: Cell[] = []
  let style: Style = {}
  const push = (run: string) => {
    for (const ch of run) out.push({ ch, style, seg: null, run })
  }
  let at = 0
  for (const m of line.matchAll(/\x1b\[([0-9;]*)m/g)) {
    push(line.slice(at, m.index))
    style = applySgr(style, (m[1] || '0').split(';').map(Number))
    at = (m.index ?? 0) + m[0].length
  }
  push(line.slice(at))
  return out
}

const plainOf = (cells: Cell[]) => cells.map(c => c.ch).join('')
const textOf = (cells: Cell[], seg: string) => plainOf(cells.filter(c => c.seg === seg)).trim()

const printable = (text: string) => text.replace(/[\x00-\x1f\x7f-\x9f]/g, ' ')

function cells(text: string, style: Style = {}, seg: string | null = null): Cell[] {
  return [...printable(text)].map(ch => ({ ch, style, seg }))
}

function mark(row: Cell[], re: RegExp, seg: (m: RegExpMatchArray) => string) {
  const plain = plainOf(row)
  for (const m of plain.matchAll(re)) {
    const start = [...plain.slice(0, m.index)].length
    for (let i = start; i < start + [...m[0]].length && i < row.length; i++) {
      const cell = row[i]
      if (cell) cell.seg = seg(m)
    }
  }
}

function tokens(size: string): number {
  return /k$/.test(size) ? parseFloat(size) * 1000 : /M$/.test(size) ? parseFloat(size) * 1e6 : Number(size)
}

function short(n: number): string {
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`
  if (n >= 9950) return `${Math.floor(n / 1e3)}k`
  if (n >= 1000) return `${(n / 1e3).toFixed(1)}k`
  return String(Math.floor(n))
}

function level(pct: number): string | undefined {
  return xterm(pct >= 80 ? 203 : pct >= 50 ? 221 : 114)
}

function bars(row: Cell[]): number[] {
  const all = row.flatMap((c, i) => (c.ch === '│' ? [i] : []))
  const dim = (i: number) => row[i]?.style.dimColor === true
  const shhtack = all.some(i => dim(i) && row[i]?.run === '│')
  return shhtack ? all.filter(i => !(dim(i) && /[^\s│]/u.test(row[i]?.run ?? ''))) : all
}

function paint(bar: Bar): Bar {
  for (const card of bar.cards) {
    if (card.color || card.seg === 'ctx') continue
    const cell = bar.rows.flat().find(c => c.seg === card.seg && c.ch.trim())
    card.color = cell?.style.backgroundColor ?? cell?.style.color
  }
  return bar
}

function mainBar(text: string): Bar {
  const [head = '', ...rest] = text.split('\n')
  const top = styledCells(head)
  const [first = top.length, second = top.length] = bars(top)
  let boldRuns = 0
  top.forEach((c, i) => {
    if (i >= first) return
    const bold = !c.style.backgroundColor && c.style.bold === true
    if (bold && !top[i - 1]?.style.bold) boldRuns++
    if (c.style.backgroundColor) c.seg = 'badge'
    else if (bold) c.seg = boldRuns === 1 ? 'model' : 'effort'
    else if (c.style.dimColor) c.seg = 'dir'
  })
  for (let i = first + 1; i < second; i++) {
    const cell = top[i]
    if (cell?.ch.trim()) cell.seg = 'ctx'
  }
  mark(top, /5h \d+% ↻\d+h\d+m/g, () => '5h')
  mark(top, /7d \d+%(?: ↻\w+)?/g, () => '7d')

  const plain = plainOf(top)
  const ctx = [...plain].slice(first + 1, second).join('').match(/(\d+)% (\S+)/)
  const ctxPct = Number(ctx?.[1] ?? 0)
  const tok = ctx?.[2] ?? '?'
  const ctxTokens = tokens(tok)
  const window = ctxPct >= 2 ? Math.round(ctxTokens / (ctxPct / 100)) : 0
  const cards: Card[] = [
    { seg: 'badge', lines: [`${textOf(top, 'badge')}: which launcher this session runs under.`, 'Set by SHHTACK_STATUSLINE_LABEL / _COLOR.'] },
    { seg: 'model', lines: [`Model: ${textOf(top, 'model')}`] },
    ...(textOf(top, 'effort') ? [{ seg: 'effort', lines: [`Effort: ${textOf(top, 'effort')}`, 'The session’s reasoning effort level, not one a skill or subagent set.'] }] : []),
    { seg: 'dir', lines: [`Working folder: ${textOf(top, 'dir')}`] },
    {
      seg: 'ctx',
      lines: [
        `Context: ${ctxPct}% of the window used, ${tok} tokens${window ? ` of ~${Math.round(window / 1000)}k` : ''}.`,
        'Each bar colour is a category in the row below; ▱ is free space.',
        'Hover a category below for what it holds.',
      ],
    },
    ...limitCards(plain),
  ]

  const legend = rest.map(line => {
    const row = styledCells(line)
    mark(row, /■ (\w+) (\S+)/g, m => `cat-${m[1]}`)
    for (const m of plainOf(row).matchAll(/■ (\w+) (\S+)/g)) {
      const name = m[1] ?? ''
      const size = m[2] ?? ''
      const share =
        ctxTokens && ctxPct && name !== 'free' && name !== 'buf'
          ? ` (${Math.round((tokens(size) / ctxTokens) * 100)}% of what's used)`
          : ''
      cards.push({ seg: `cat-${name}`, lines: [`${name}: ${size} tokens${share}`, CATEGORIES[name] ?? ''] })
    }
    return row
  })

  return paint({ rows: [top, ...legend], cards })
}

function limitCards(plain: string): Card[] {
  const cards: Card[] = []
  const h5 = plain.match(/5h (\d+)% ↻(\d+)h(\d+)m/)
  const d7 = plain.match(/7d (\d+)%(?: ↻(?:(\d+)d(\d+)h|(\d+)h(\d+)m))?/)
  if (h5) cards.push({ seg: '5h', lines: [`5-hour usage limit: ${h5[1]}% used.`, `Resets in ${h5[2]}h ${h5[3]}m.`] })
  if (d7) {
    const mins = d7[2] ? (Number(d7[2]) * 24 + Number(d7[3])) * 60 : d7[4] ? Number(d7[4]) * 60 + Number(d7[5]) : -1
    const at = new Date(Date.now() + mins * 60000)
    const pad = (n: number) => String(n).padStart(2, '0')
    const when = `${at.toLocaleString('en-CA', { weekday: 'short' })} ${pad(at.getHours())}:${d7[2] ? '00' : pad(at.getMinutes())}`
    cards.push({
      seg: '7d',
      lines: [
        `Weekly usage limit: ${d7[1]}% used.`,
        mins < 0 ? '' : d7[2] ? `Resets in ${d7[2]}d ${Number(d7[3])}h, around ${when}.` : `Resets in ${d7[4]}h ${d7[5]}m, at ${when}.`,
      ],
    })
  }
  return cards
}

function modelName(id: string): string {
  const m = id.match(/^claude-([a-z]+)-(\d+)-(\d+)/)
  return m ? `${(m[1] ?? '').replace(/^./, c => c.toUpperCase())} ${m[2]}.${m[3]}` : id
}

function agentBar(agent: AgentInfo | undefined, main: Bar): Bar {
  const dim: Style = { dimColor: true }
  const head = main.rows[0] ?? []
  const [, at] = bars(head)
  const limits = at === undefined ? [] : [...cells(' '), ...head.slice(at)]
  const limitCards = main.cards.filter(c => c.seg === '5h' || c.seg === '7d')
  const badge = (name: string) => cells(` ${name} `, { bold: true, color: xterm(15), backgroundColor: xterm(AGENT_BADGE) }, 'badge')

  if (!agent) {
    const gone = { seg: 'badge', lines: ['Viewing an agent this session no longer lists.', 'Its numbers are gone; the limits are the account’s.'] }
    return paint({ rows: [[...badge('agent'), ...limits]], cards: [gone, ...limitCards] })
  }

  const name = agent.name ?? agent.type
  const top = badge(name)
  const badgeEnd = top.length
  const cards: Card[] = [
    {
      seg: 'badge',
      lines: [`Viewing agent ${name} (${agent.type}), ${agent.status}.`, `Task: ${agent.description}`, `Folder: ${agent.cwd}`, 'Its numbers are its own; the limits are the account’s.'],
    },
  ]
  const model = agent.lastRequest?.model ?? agent.model
  if (model) {
    top.push(...cells(' '), ...cells(modelName(model), { bold: true }, 'model'))
    cards.push({ seg: 'model', lines: [`Model: ${model}`] })
  }
  const set = agent.effort
  const carried = agent.lastRequest ? (agent.lastRequest.effort ?? 'none') : undefined
  if (set !== undefined || agent.lastRequest?.effort != null) {
    const differs = set !== undefined && carried !== undefined && set !== carried
    top.push(...cells(' '), ...cells(differs ? `${set}→${carried}` : String(carried ?? set), { bold: true }, 'effort'))
    cards.push({
      seg: 'effort',
      lines: [
        `Effort: ${carried ?? set}${carried === undefined ? ', as set; Claude Code reports no request for it.' : ', as its last request carried it.'}`,
        set === undefined ? 'None set for it: it takes the session’s.' : `Set for it: ${set}${differs ? ', not what its last request carried.' : '.'}`,
      ],
    })
  }
  top.push(...cells(top.length > badgeEnd ? '  ' : ' '), ...cells(agent.description, dim, 'dir'), ...cells(' '), ...cells('│', dim), ...cells(' '))

  const window = agent.contextWindowSize
  const used = agent.tokenCount
  if (window) {
    const pct = Math.round((used * 100) / window)
    let k = Math.min(20, Math.round((used * 20) / window))
    if (k === 0 && used > window / 250) k = 1
    top.push(...cells('▰'.repeat(k), { color: xterm(141) }, 'ctx'), ...cells('▱'.repeat(20 - k), { color: xterm(237) }, 'ctx'))
    top.push(...cells(' '), ...cells(`${pct}%`, { color: level(pct) }, 'ctx'), ...cells(' '))
    cards.push({
      seg: 'ctx',
      lines: [
        `Context: about ${pct}% of ${short(window)}, ${short(used)} tokens.`,
        'Its latest request’s input plus its output so far, as the tasks list counts it.',
        'No per-category split: Claude Code gives none for an agent.',
      ],
    })
  } else {
    cards.push({ seg: 'ctx', lines: [`Tokens: ${short(used)}.`, 'No context window is known for this agent.'] })
  }
  top.push(...cells(short(used), dim, 'ctx'))
  if (agent.cost) {
    top.push(...cells(' '), ...cells(`$${agent.cost.usd.toFixed(agent.cost.usd < 1 ? 3 : 2)}`, dim, 'cost'))
    cards.push({ seg: 'cost', lines: [`Cost: $${agent.cost.usd.toFixed(4)}, an estimate.`, 'This agent’s own requests, as /cost prices them.'] })
  }
  top.push(...limits)
  cards.push(...limitCards)

  const usage = agent.usage ?? []
  const legend = usage.length
    ? USAGE.flatMap((u, i) => {
        const seg = `use-${u.name}`
        const n = usage.reduce((sum, row) => sum + row[u.key], 0)
        cards.push({ seg, lines: [`${u.name}: ${short(n)} tokens`, u.about] })
        return [...cells(i ? '  ' : ''), ...cells('■', { color: xterm(u.color) }, seg), ...cells(' '), ...cells(u.name, dim, seg), ...cells(` ${short(n)}`, {}, seg)]
      })
    : []

  return paint({ rows: legend.length ? [top, legend] : [top], cards })
}

let viewed: string | undefined
let ticker: { cancel: () => void } | undefined
let cards: Card[] = []

function follow($: EngineInterface, agentId: string | undefined) {
  if (agentId === viewed) return
  viewed = agentId
  ticker?.cancel()
  ticker = agentId === undefined ? undefined : $.clock.every(REFRESH_MS, () => $.ui.invalidate('ui.render'))
  $.ui.invalidate('ui.render')
}

const scope = (seg: string) => `sl-${seg}`

export const register: Register = on => {
  on('ui.render', { component: 'StatusLine' }, async ($, e, next) => {
    if (!e.props.text || /\x1b(?!\[[0-9;]*m)|[\x00-\x08\x0b\x0c\x0e-\x1a\x1c-\x1f\x7f-\x9f]/.test(e.props.text)) return next(e)
    const main = mainBar(e.props.text)
    const shown = viewed === undefined ? main : agentBar((await $.agent.list()).find(a => a.id === viewed), main)
    if (JSON.stringify(shown.cards) !== JSON.stringify(cards)) {
      cards = shown.cards
      $.ui.invalidate('ui.render')
    }

    const setting = await $.settings.read({ key: 'statusLine' }).catch(() => undefined)
    const pad = Math.min(48, Math.max(0, Math.floor(Number((setting as { padding?: unknown } | undefined)?.padding) || 0)))
    const { Box, Text } = $.ui.resolve(e)
    return (
      <Box key="statusline" flexDirection="column" paddingX={pad}>
        {shown.rows.slice(0, e.props.maxRows).map((row, r) => (
          <Box key={`row-${r}`} flexDirection="row">
            {runs(fit(row, e.props.columns - 2 * pad)).map((run, i) => (
              <Text
                key={String(i)}
                wrap="truncate-end"
                {...run.style}
                hover={run.seg ? { scope: scope(run.seg), underline: true } : undefined}
              >
                {run.text}
              </Text>
            ))}
          </Box>
        ))}
      </Box>
    )
  })

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    if (e.surface !== 'terminal') return next(e)
    follow($, e.props.view.agentId)
    const beneath = await next(e)
    if (e.props.hasSurvey || cards.length === 0) return beneath
    const { Box, Text } = $.ui.resolve(e)
    return (
      <Box flexDirection="column">
        {beneath}
        {cards.map(card => (
          <Box
            key={card.seg}
            display="none"
            hover={{ scope: scope(card.seg), display: 'flex' }}
            flexDirection="column"
            borderStyle="round"
            borderColor={card.color ?? ACCENT}
            paddingX={1}
          >
            {card.lines.filter(Boolean).map((l, i) => (
              <Text key={String(i)} color={i === 0 ? (card.color ?? ACCENT) : undefined} bold={i === 0}>
                {printable(l)}
              </Text>
            ))}
          </Box>
        ))}
      </Box>
    )
  })
}

const graphemes = new Intl.Segmenter(undefined, { granularity: 'grapheme' })
const WIDE = /\p{Emoji_Presentation}|\uFE0F|[\u1100-\u115F\u2E80-\uA4CF\uAC00-\uD7A3\uF900-\uFAFF\uFE30-\uFE4F\uFF00-\uFF60\uFFE0-\uFFE6\u{20000}-\u{3FFFD}]/u

function fit(row: Cell[], columns: number): Cell[] {
  const clusters = [...graphemes.segment(plainOf(row))].map(g => ({ cells: [...g.segment].length, width: WIDE.test(g.segment) ? 2 : 1 }))
  if (clusters.reduce((n, c) => n + c.width, 0) <= columns) return row
  let width = 0
  let end = 0
  for (const c of clusters) {
    if (width + c.width > columns - 1) break
    width += c.width
    end += c.cells
  }
  return [...row.slice(0, end), { ch: '…', style: {}, seg: null }]
}

function runs(row: Cell[]): { text: string; style: Style; seg: string | null }[] {
  const out: { text: string; style: Style; seg: string | null }[] = []
  for (const c of row) {
    const prev = out[out.length - 1]
    if (prev && prev.seg === c.seg && JSON.stringify(prev.style) === JSON.stringify(c.style)) prev.text += c.ch
    else out.push({ text: c.ch, style: c.style, seg: c.seg })
  }
  return out
}
