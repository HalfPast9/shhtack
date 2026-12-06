import { expect, mock, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { AgentInfo, On } from 'claude-code'

const SCRIPT_OUTPUT =
  '\x1b[1;97;48;2;204;120;92m CLAUDE \x1b[0m \x1b[1mOpus 5.5\x1b[0m \x1b[1mhigh\x1b[0m  \x1b[2m~/code/app\x1b[0m \x1b[2m│\x1b[0m ' +
  '\x1b[38;5;75m▰\x1b[38;5;209m▰\x1b[38;5;43m▰\x1b[38;5;220m▰\x1b[38;5;250m▰\x1b[38;5;141m▰▰▰▰▰▰\x1b[38;5;238m▰▰▰' +
  '\x1b[38;5;237m▱▱▱▱▱▱\x1b[0m \x1b[38;5;114m42%\x1b[0m \x1b[2m84k\x1b[0m \x1b[2m│\x1b[0m \x1b[2m5h\x1b[0m ' +
  '\x1b[38;5;221m67%\x1b[0m \x1b[2m↻2h10m\x1b[0m \x1b[2m7d\x1b[0m \x1b[38;5;221m55%\x1b[0m \x1b[2m↻4d00h\x1b[0m\n' +
  '\x1b[38;5;75m■\x1b[0m \x1b[2mmcp\x1b[0m 2.0k  \x1b[38;5;141m■\x1b[0m \x1b[2mmsgs\x1b[0m 62k  \x1b[38;5;237m■\x1b[0m \x1b[2mfree\x1b[0m 83k'

const MAIN_ROWS = [
  ' CLAUDE  Opus 5.5 high  ~/code/app │ ▰▰▰▰▰▰▰▰▰▰▰▰▰▰▱▱▱▱▱▱ 42% 84k │ 5h 67% ↻2h10m 7d 55% ↻4d00h',
  '■ mcp 2.0k  ■ msgs 62k  ■ free 83k',
]
const LIMITS = '│ 5h 67% ↻2h10m 7d 55% ↻4d00h'

const STATUS = { plugin: 'shhtack', component: 'StatusLine', surface: 'terminal' } as const
const STATUS_PROPS: { text: string | null; isManaged: boolean; isWorking: boolean; maxRows: number; columns: number } = { text: SCRIPT_OUTPUT, isManaged: false, isWorking: false, maxRows: 5, columns: 160 }

const BAND_PROPS = {
  hasSurvey: false,
  isCollapsed: false,
  isWorking: false,
  maxRows: 10,
  bodyColumns: 80,
  scroll: { offset: 0, bodyRows: 9 },
}

const EXPLORER: AgentInfo = {
  id: 'a1',
  description: 'find the flaky test',
  type: 'Explore',
  status: 'running',
  kind: 'local_agent',
  taskStatus: 'running',
  label: 'find the flaky test',
  startTime: 0,
  cwd: '/home/me/code/app',
  model: 'claude-haiku-5-5',
  effort: 'high',
  lastRequest: { at: 0, model: 'claude-haiku-5-5', effort: 'medium' },
  contextWindowSize: 1_000_000,
  tokenCount: 30_000,
  tokenSamples: [30_000],
  usage: [
    {
      input_tokens: 1200,
      output_tokens: 800,
      cache_read_input_tokens: 25_000,
      cache_creation_input_tokens: 3000,
      model: 'claude-haiku-5-5',
    },
  ],
  cost: { usd: 0.0123 },
  hasRow: true,
}

// A teammate in a terminal pane of its own: Claude Code knows no model, window, usage or cost for it.
const PANE_TEAMMATE: AgentInfo = {
  id: 't1',
  teammateId: 'reviewer@team',
  name: 'reviewer',
  description: 'review the diff',
  type: 'teammate',
  status: 'idle',
  kind: 'in_process_teammate',
  taskStatus: 'running',
  label: 'review the diff',
  startTime: 0,
  cwd: '/home/me/code/app',
  tokenCount: 5000,
  tokenSamples: [5000],
  hasRow: true,
}

function agents(on: On, list: AgentInfo[], settings: Record<string, unknown> = {}) {
  on('agent.list', () => ({ value: list }))
  on('settings.read', () => ({ value: settings }))

  return mock.clock(on)
}

async function view($: Engine, agentId?: string) {
  const band = await $.ui.mount({
    plugin: 'shhtack',
    component: 'AbovePrompt',
    surface: 'terminal',
    props: { ...BAND_PROPS, view: agentId ? { agentId } : {} },
  })
  await band.unmount()
}

async function rowsOf($: Engine, props: Partial<typeof STATUS_PROPS> = {}) {
  const ui = await $.ui.mount({ ...STATUS, props: { ...STATUS_PROPS, ...props } })
  if (props.text !== null) expect(await ui.keepsBeneath()).toBe(false)
  const rows: string[] = []
  for (let r = 0; ; r++) {
    const row = await ui.find({ key: `row-${r}` })
    if (!row) break
    rows.push(row.text)
  }
  await ui.unmount()

  return rows
}

async function cardLines($: Engine) {
  const band = await $.ui.mount({
    plugin: 'shhtack',
    component: 'AbovePrompt',
    surface: 'terminal',
    props: { ...BAND_PROPS, view: {} },
  })
  const texts = (await band.findAll({ type: 'Text' })).map(t => t.text)
  await band.unmount()

  return texts
}

test('the main view draws the status line as the script printed it', async ($, on) => {
  agents(on, [EXPLORER])
  await view($)

  expect(await rowsOf($)).toEqual(MAIN_ROWS)
})

test("an agent's view draws that agent's model, context, tokens and cost, with the account limits", async ($, on) => {
  agents(on, [EXPLORER])
  await view($, 'a1')

  const [top, legend, ...rest] = await rowsOf($)
  expect(top).toBe(` Explore  Haiku 5.5 high→medium  find the flaky test │ ▰▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱ 3% 30k $0.012 ${LIMITS}`)
  expect(legend).toBe('■ in 1.2k  ■ cached 25k  ■ written 3.0k  ■ out 800')
  expect(rest).toEqual([])
})

test('switching back to the main view draws the main session again', async ($, on) => {
  agents(on, [EXPLORER])
  await view($, 'a1')
  await view($)

  expect(await rowsOf($)).toEqual(MAIN_ROWS)
})

test("numbers Claude Code doesn't give for an agent are left out, not taken from the main session", async ($, on) => {
  agents(on, [PANE_TEAMMATE])
  await view($, 't1')

  expect(await rowsOf($)).toEqual([` reviewer  review the diff │ 5.0k ${LIMITS}`])
})

test('an agent the session no longer lists keeps only the limits', async ($, on) => {
  agents(on, [])
  await view($, 'gone')

  expect(await rowsOf($)).toEqual([` agent  ${LIMITS}`])
})

test("the viewed agent's numbers refresh while it runs", async ($, on) => {
  const running = { ...EXPLORER }
  const clock = agents(on, [running])
  await view($, 'a1')

  const ui = await $.ui.mount({ ...STATUS, props: STATUS_PROPS })
  expect(await ui.keepsBeneath()).toBe(false)
  expect((await ui.find({ key: 'row-0' }))?.text).toContain('3% 30k')
  running.tokenCount = 120_000
  await clock.advance(5000)
  expect((await ui.find({ key: 'row-0' }))?.text).toContain('12% 120k')
  await ui.unmount()
})

test("the hover cards describe the agent in view, then the main session's again", async ($, on) => {
  agents(on, [EXPLORER])
  await view($, 'a1')
  await rowsOf($)

  const agentCards = await cardLines($)
  expect(agentCards).toContain('Viewing agent Explore (Explore), running.')
  expect(agentCards).toContain('Context: about 3% of 1.0M, 30k tokens.')
  expect(agentCards).toContain('Cost: $0.0123, an estimate.')
  expect(agentCards).toContain('Effort: medium, as its last request carried it.')
  expect(agentCards).toContain('Set for it: high, not what its last request carried.')
  expect(agentCards).toContain('5-hour usage limit: 67% used.')
  expect(agentCards.some(line => line.startsWith('Working folder'))).toBe(false)

  await view($)
  await rowsOf($)
  const mainCards = await cardLines($)
  expect(mainCards).toContain('Model: Opus 5.5')
  expect(mainCards).toContain('Effort: high')
  expect(mainCards).toContain('Working folder: ~/code/app')
  expect(mainCards.some(line => line.startsWith('Viewing agent'))).toBe(false)
})

test('with no status line command it draws nothing of its own', async ($, on) => {
  agents(on, [EXPLORER])
  await view($, 'a1')

  expect(await rowsOf($, { text: null })).toEqual([])
})

test("the hover cards and the skill button's row share the band", async ($, on) => {
  agents(on, [EXPLORER])
  on('command.list', () => ({ value: [{ name: 'pstack:tdd', description: 'tdd', source: 'plugin', plugin: 'pstack' }] }))
  on('turn.complete', () => ({ text: '' }))
  await $.turn.complete({
    answer: 'Done.\n\nSkill: /pstack:tdd — the fix needs a failing test first',
    durationMs: 1,
    isAborted: false,
    turnId: 't1',
    reason: 'answer',
  })
  await view($, 'a1')
  await rowsOf($)

  const band = await cardLines($)
  expect(band).toContain('💡 /pstack:tdd — the fix needs a failing test first ')
  expect(band).toContain('Viewing agent Explore (Explore), running.')
})

test('an agent whose effort its requests carried as set shows it once', async ($, on) => {
  agents(on, [{ ...EXPLORER, lastRequest: { at: 0, model: 'claude-haiku-5-5', effort: 'high' } }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toStartWith(' Explore  Haiku 5.5 high  find the flaky test │')
})

test('an agent with no effort set shows the one its last request carried', async ($, on) => {
  agents(on, [{ ...EXPLORER, effort: undefined }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toStartWith(' Explore  Haiku 5.5 medium  find the flaky test │')
})

test('a row wider than the terminal is cut once, at its edge', async ($, on) => {
  agents(on, [EXPLORER])
  await view($)

  const [top, legend] = await rowsOf($, { columns: 40 })
  expect(top).toBe(`${MAIN_ROWS[0]?.slice(0, 39)}…`)
  expect(legend).toBe(MAIN_ROWS[1])
})

test('an effort its requests carried higher than set is not called lowered', async ($, on) => {
  agents(on, [{ ...EXPLORER, effort: 'low', lastRequest: { at: 0, model: 'claude-haiku-5-5', effort: 'high' } }])
  await view($, 'a1')
  await rowsOf($)

  const cards = await cardLines($)
  expect(cards).toContain('Effort: high, as its last request carried it.')
  expect(cards).toContain('Set for it: low, not what its last request carried.')
  expect(cards.some(line => line.includes('lowered'))).toBe(false)
})

test('an agent whose requests carried no effort says so', async ($, on) => {
  agents(on, [{ ...EXPLORER, lastRequest: { at: 0, model: 'claude-haiku-5-5' } }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toStartWith(' Explore  Haiku 5.5 high→none  find the flaky test │')
  const cards = await cardLines($)
  expect(cards).toContain('Effort: none, as its last request carried it.')
  expect(cards).toContain('Set for it: high, not what its last request carried.')
})

test('an agent with no request reported shows the effort set for it', async ($, on) => {
  agents(on, [{ ...EXPLORER, lastRequest: undefined }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toContain(' high  find the flaky test │')
  expect(await cardLines($)).toContain('Effort: high, as set; Claude Code reports no request for it.')
})

test("another surface's view leaves the terminal's status line alone", async ($, on) => {
  agents(on, [EXPLORER])
  await view($)
  const band = await $.ui.mount({
    plugin: 'shhtack',
    component: 'AbovePrompt',
    surface: 'desktop',
    props: { ...BAND_PROPS, view: { agentId: 'a1' } },
  })
  await band.unmount()

  expect(await rowsOf($)).toEqual(MAIN_ROWS)
})

async function textsOf($: Engine, text: string) {
  const ui = await $.ui.mount({ ...STATUS, props: { ...STATUS_PROPS, text } })
  const texts = (await ui.findAll({ type: 'Text' })).filter(t => t.text)
  const beneath = await ui.keepsBeneath()
  await ui.unmount()

  return { texts, beneath }
}

test('a default colour after a set one draws in the default colour', async ($, on) => {
  agents(on, [])
  await view($)

  const { texts } = await textsOf($, '\x1b[31mred\x1b[39m plain \x1b[41mon red\x1b[49m bare')
  const plain = texts.find(t => t.text.includes('plain'))
  const bare = texts.find(t => t.text.includes('bare'))
  expect(plain?.text).toBe(' plain ')
  expect(plain?.props.color).toBeUndefined()
  expect(bare?.text).toBe(' bare')
  expect(bare?.props.backgroundColor).toBeUndefined()
})

test('a bright background is drawn', async ($, on) => {
  agents(on, [])
  await view($)

  const { texts } = await textsOf($, '\x1b[101mbright\x1b[0m')
  expect(texts.find(t => t.text === 'bright')?.props.backgroundColor).toBe('#ff0000')
})

test('italic, underline and inverse are drawn', async ($, on) => {
  agents(on, [])
  await view($)

  const { texts } = await textsOf($, '\x1b[3mi\x1b[23m \x1b[4mu\x1b[24m \x1b[7mv\x1b[27m')
  expect(texts.find(t => t.text === 'i')?.props.italic).toBe(true)
  expect(texts.find(t => t.text === 'u')?.props.underline).toBe(true)
  expect(texts.find(t => t.text === 'v')?.props.inverse).toBe(true)
  expect(texts.find(t => t.text === ' ')?.props.italic).not.toBe(true)
})

for (const [what, text] of [
  ['a link', 'see \x1b]8;;https://example.com\x07docs\x1b]8;;\x07 here'],
  ['an erase to the end of the line', 'model\x1b[K'],
  ['a window title', '\x1b]0;my title\x07model'],
  ['a bell', 'model\x07'],
  ['a NUL', 'model\x00'],
  ['a DEL', 'model\x7f'],
  ['an 8-bit CSI', '\x9b31mmodel'],
] as const) {
  test(`a status line with ${what} is handed to Claude Code as it came`, async ($, on) => {
    agents(on, [EXPLORER])
    for (const agentId of [undefined, 'a1']) {
      await view($, agentId)
      expect((await textsOf($, text)).beneath).toBe(true)
    }
  })
}

test("a │ in the folder's name stays in the folder's card", async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: SCRIPT_OUTPUT.replace('~/code/app', '~/a│b') })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: ~/a│b')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test('the colour after SGR 58 is not read as styles', async ($, on) => {
  agents(on, [])
  await view($)

  const { texts } = await textsOf($, '\x1b[58;2;1;3;7mA\x1b[0m \x1b[58;5;3mB')
  for (const t of ['A', 'B']) {
    const found = texts.find(x => x.text === t)
    expect(found?.props.italic).not.toBe(true)
    expect(found?.props.inverse).not.toBe(true)
  }
})

test('a tab is drawn by the mod, not handed on', async ($, on) => {
  agents(on, [])
  await view($)

  expect((await textsOf($, 'a\tb')).beneath).toBe(false)
})

test("an emoji in the folder's name leaves the context card right", async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: SCRIPT_OUTPUT.replace('~/code/app', '~/x🙂y🚀') })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: ~/x🙂y🚀')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test("a folder whose name starts with │ stays in the folder's card", async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: SCRIPT_OUTPUT.replace('~/code/app', '│app') })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: │app')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test("a status line whose │ separators aren't dim still gets its folder and context cards", async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: SCRIPT_OUTPUT.replaceAll('\x1b[2m│\x1b[0m', '│') })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: ~/code/app')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
  expect(cards).toContain('5-hour usage limit: 67% used.')
})

test('an agent with no effort set whose request carried a null one shows no effort', async ($, on) => {
  agents(on, [{ ...EXPLORER, effort: undefined, lastRequest: { at: 0, model: 'claude-haiku-5-5', effort: null as unknown as undefined } }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toStartWith(' Explore  Haiku 5.5  find the flaky test │')
})

for (const [what, sep] of [
  ['dim spaces', '\x1b[2m │ \x1b[0m'],
  ['bold spaces', '\x1b[1m │ \x1b[0m'],
  ['a background', '\x1b[44m │ \x1b[0m'],
  ['no-break spaces', ' │ '],
  ['tabs', '\t│\t'],
] as const) {
  test(`a status line whose separators have ${what} parses as the main session's`, async ($, on) => {
    agents(on, [EXPLORER])
    const text = SCRIPT_OUTPUT.replaceAll(' \x1b[2m│\x1b[0m ', sep)
    await view($)
    await rowsOf($, { text })
    const cards = await cardLines($)
    expect(cards).toContain('Working folder: ~/code/app')
    expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')

    await view($, 'a1')
    const [top] = await rowsOf($, { text })
    expect(top).toContain('5h 67%')
  })
}

test('a row whose clusters fit is drawn whole, and a cut never splits a cluster', async ($, on) => {
  agents(on, [])
  await view($)
  const family = '\u{1f468}\u200d\u{1f469}\u200d\u{1f467}'
  const nfd = 'cafe\u0301'
  const text = SCRIPT_OUTPUT.replace('~/code/app', `~/${family}${nfd}`)
  const row = MAIN_ROWS[0]?.replace('~/code/app', `~/${family}${nfd}`) ?? ''
  const width = [...row].length - 4
  const before = row.slice(0, row.indexOf(family))

  expect((await rowsOf($, { text, columns: width }))[0]).toBe(row)
  expect((await rowsOf($, { text, columns: before.length + 2 }))[0]).toBe(`${before}…`)
  expect((await rowsOf($, { text, columns: before.length + 3 }))[0]).toBe(`${before}${family}…`)
})

test("the statusLine setting's padding sits and cuts the row as Claude Code's own line does", async ($, on) => {
  agents(on, [], { statusLine: { type: 'command', command: 'x', padding: 4 } })
  await view($)

  const ui = await $.ui.mount({ ...STATUS, props: { ...STATUS_PROPS, columns: 40 } })
  expect((await ui.find({ key: 'statusline' }))?.props.paddingX).toBe(4)
  expect((await ui.find({ key: 'row-0' }))?.text).toBe(`${MAIN_ROWS[0]?.slice(0, 31)}…`)
  await ui.unmount()
})

test("control characters in an agent's fields are drawn as spaces", async ($, on) => {
  agents(on, [{ ...EXPLORER, description: 'line one\nline two\x07' }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toContain(' line one line two  │')
  expect(await cardLines($)).toContain('Task: line one line two ')
})

test('a 256-colour index or RGB value out of range draws no invalid colour', async ($, on) => {
  agents(on, [])
  await view($)

  const { texts } = await textsOf($, '\x1b[38;5;300mA\x1b[0m \x1b[38;2;300;0;0mB\x1b[0m \x1b[38;5;256mC\x1b[0m \x1b[38;5;255mD')
  expect(texts.find(t => t.text === 'A')?.props.color).toBeUndefined()
  expect(texts.find(t => t.text === 'C')?.props.color).toBeUndefined()
  expect(texts.find(t => t.text === 'D')?.props.color).toBe('#eeeeee')
  expect(texts.find(t => t.text === 'B')?.props.color).toBe('#ff0000')
})

test('a status line dim from end to end still splits at its │s', async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: '\x1b[2m\x1b[1mOpus\x1b[22;2m ~/app │ 42% 84k │ 5h 67% ↻2h10m\x1b[0m' })

  expect(await cardLines($)).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test("a dim folder's │ stays in it when a separator shares a plain run with other text", async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: SCRIPT_OUTPUT.replace('~/code/app\x1b[0m \x1b[2m│\x1b[0m', '~/a│b\x1b[0m main │') })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: ~/a│b')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test('a settings read that fails leaves the row unpadded', async ($, on) => {
  on('agent.list', () => ({ value: [] }))
  mock.clock(on)
  await view($)

  const ui = await $.ui.mount({ ...STATUS, props: STATUS_PROPS })
  expect((await ui.find({ key: 'row-0' }))?.text).toBe(MAIN_ROWS[0])
  await ui.unmount()
})

test("a dim folder's │ stays in it when one separator is dim-wrapped", async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: SCRIPT_OUTPUT.replace('~/code/app', '~/a│b').replace(' \x1b[2m│\x1b[0m ', '\x1b[2m │ \x1b[0m') })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: ~/a│b')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test('a foreign line whose dim run holds the folder and a separator splits there, as before', async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: '\x1b[1mOpus\x1b[0m \x1b[2m~/app │ \x1b[0m\x1b[38;5;114m42%\x1b[0m 84k \x1b[90m│\x1b[0m 5h 67% ↻2h10m' })

  const cards = await cardLines($)
  expect(cards).toContain('Working folder: ~/app')
  expect(cards).toContain('Context: 42% of the window used, 84k tokens of ~200k.')
})

test('an 8-bit control character in an agent field is drawn as a space', async ($, on) => {
  agents(on, [{ ...EXPLORER, description: 'line one\x85line two' }])
  await view($, 'a1')

  const [top] = await rowsOf($)
  expect(top).toContain(' line one line two │')
})

test('a fractional padding rounds down, and a large one is kept', async ($, on) => {
  agents(on, [], { statusLine: { type: 'command', command: 'x', padding: 10.6 } })
  await view($)

  const ui = await $.ui.mount({ ...STATUS, props: { ...STATUS_PROPS, columns: 60 } })
  expect((await ui.find({ key: 'statusline' }))?.props.paddingX).toBe(10)
  expect((await ui.find({ key: 'row-0' }))?.text).toBe(`${MAIN_ROWS[0]?.slice(0, 39)}…`)
  await ui.unmount()
})

test('a negative padding counts as none', async ($, on) => {
  agents(on, [], { statusLine: { type: 'command', command: 'x', padding: -4 } })
  await view($)

  const ui = await $.ui.mount({ ...STATUS, props: STATUS_PROPS })
  expect((await ui.find({ key: 'statusline' }))?.props.paddingX).toBe(0)
  expect((await ui.find({ key: 'row-0' }))?.text).toBe(MAIN_ROWS[0])
  await ui.unmount()
})

test('a text symbol made emoji by VS16 counts two cells', async ($, on) => {
  agents(on, [])
  await view($)
  const heart = '\u2764\ufe0f'
  const text = SCRIPT_OUTPUT.replace('~/code/app', `~/${heart}`)
  const row = MAIN_ROWS[0]?.replace('~/code/app', `~/${heart}`) ?? ''

  expect((await rowsOf($, { text, columns: [...row].length }))[0]).toBe(row)
  expect((await rowsOf($, { text, columns: [...row].length - 1 }))[0]).toEndWith('…')
})

test('a foreign line with a dim-wrapped separator but no lone dim │ reads its folder as main does', async ($, on) => {
  agents(on, [])
  await view($)
  await rowsOf($, { text: '\x1b[1mOpus\x1b[0m \x1b[2m~/a│b\x1b[0m\x1b[2m │ \x1b[0m42% 84k \x1b[2m │ \x1b[0m5h 67% ↻2h10m' })

  expect(await cardLines($)).toContain('Working folder: ~/a')
})
