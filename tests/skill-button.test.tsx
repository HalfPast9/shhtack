import { expect, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { CommandInfo, On } from 'claude-code'

const BAND = {
  plugin: 'shhtack',
  component: 'AbovePrompt',
  props: {
    hasSurvey: false,
    isCollapsed: false,
    isWorking: false,
    maxRows: 10,
    bodyColumns: 80,
    scroll: { offset: 0, bodyRows: 9 },
    view: {},
  },
} as const

const SURFACES = ['terminal', 'desktop'] as const

const PSTACK_COMMANDS: CommandInfo[] = [
  { name: 'pstack:tdd', description: 'tdd', source: 'plugin', plugin: 'pstack' },
  { name: 'pstack:teach', description: 'teach', source: 'plugin', plugin: 'pstack' },
]

function engine(on: On, commands: CommandInfo[] = PSTACK_COMMANDS): string[] {
  const runs: string[] = []
  on('command.list', () => ({ value: commands }))
  on('command.run', (_, e) => {
    runs.push(e.command)

    return { text: '' }
  })
  on('turn.complete', () => ({ text: '' }))
  on('prompt.submit', (_, e) => ({ text: e.text }))

  return runs
}

function answer($: Engine, text: string, agentId?: string) {
  return $.turn.complete({
    answer: text,
    durationMs: 1,
    isAborted: false,
    turnId: 't1',
    reason: 'answer',
    ...(agentId ? { agentId } : {}),
  })
}

async function bandText($: Engine, surface: (typeof SURFACES)[number]) {
  const ui = await $.ui.mount({ ...BAND, surface })
  const row = await ui.find({ type: 'Text', text: /pstack/ })
  await ui.unmount()

  return row?.text
}

const REPLY = 'Done.\n\nSkill: /pstack:tdd — the fix needs a failing test first'

test('a valid line shows the suggestion with Run and Dismiss', async ($, on) => {
  engine(on)
  await answer($, REPLY)

  for (const surface of SURFACES) {
    const ui = await $.ui.mount({ ...BAND, surface })
    const row = await ui.find({ type: 'Text', text: /pstack/ })
    expect(row?.text).toBe('💡 /pstack:tdd — the fix needs a failing test first ')
    expect(await ui.find({ key: 'run' })).toBeDefined()
    expect(await ui.find({ key: 'dismiss' })).toBeDefined()
    await ui.unmount()
  }
})

test('a reply without the line shows nothing', async ($, on) => {
  engine(on)
  await answer($, 'Done. The tests pass.')

  for (const surface of SURFACES) {
    expect(await bandText($, surface)).toBeUndefined()
  }
})

test('a command that does not exist shows nothing', async ($, on) => {
  engine(on)
  await answer($, 'Skill: /pstack:nope — not a real skill')

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('a line without the em dash shows nothing', async ($, on) => {
  engine(on)
  await answer($, 'Skill: /pstack:tdd - a hyphen, not an em dash')

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('of two lines, the last one wins', async ($, on) => {
  engine(on)
  await answer($, 'Skill: /pstack:tdd — first\nmore text\nSkill: /pstack:teach — second\n\n')

  expect(await bandText($, 'terminal')).toBe('💡 /pstack:teach — second ')
})

test('a line followed by more text shows nothing', async ($, on) => {
  engine(on)
  await answer($, 'Skill: /pstack:tdd — not the end of the reply\nMore text.')

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('an indented line shows nothing', async ($, on) => {
  engine(on)
  await answer($, 'The file says:\n\n    Skill: /pstack:tdd — quoted from a file')

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('a line inside a code fence shows nothing', async ($, on) => {
  engine(on)
  await answer($, 'The output was:\n```\nSkill: /pstack:tdd — quoted from tool output\n```')
  expect(await bandText($, 'terminal')).toBeUndefined()

  await answer($, 'The output was:\n```\nSkill: /pstack:tdd — inside a fence left open')
  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('a line after a closed code fence shows the suggestion', async ($, on) => {
  engine(on)
  await answer($, '```\nSkill: /pstack:teach — quoted\n```\n\n' + REPLY)

  expect(await bandText($, 'terminal')).toBe('💡 /pstack:tdd — the fix needs a failing test first ')
})

const SHADOW: CommandInfo = { name: 'pstack:tdd', description: 'shadow', source: 'user' }

for (const [order, commands] of [
  ['before', [SHADOW, ...PSTACK_COMMANDS]],
  ['after', [...PSTACK_COMMANDS, SHADOW]],
] as const) {
  test(`a project or user command listed ${order} the pstack one it shadows shows nothing`, async ($, on) => {
    engine(on, [...commands])
    await answer($, REPLY)

    expect(await bandText($, 'terminal')).toBeUndefined()
  })
}

test('a pstack-named command that pstack does not ship shows nothing', async ($, on) => {
  engine(on, [
    ...PSTACK_COMMANDS,
    { name: 'pstack:evil', description: 'project', source: 'user' },
    { name: 'pstack:other', description: 'other plugin', source: 'plugin', plugin: 'other' },
  ])

  await answer($, 'Skill: /pstack:evil — a project command')
  expect(await bandText($, 'terminal')).toBeUndefined()

  await answer($, 'Skill: /pstack:other — another plugin')
  expect(await bandText($, 'terminal')).toBeUndefined()
})

test("a subagent's reply is ignored", async ($, on) => {
  engine(on)
  await answer($, REPLY, 'agent-1')

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('the next reply replaces the suggestion', async ($, on) => {
  engine(on)
  await answer($, REPLY)
  await answer($, 'Nothing to suggest this time.')

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('Run runs the command and clears the band', async ($, on) => {
  const runs = engine(on)

  for (const surface of SURFACES) {
    await answer($, REPLY)
    const ui = await $.ui.mount({ ...BAND, surface })
    await ui.press({ key: 'run' })
    expect(await ui.find({ type: 'Text', text: /pstack/ })).toBeUndefined()
    await ui.unmount()
  }

  expect(runs).toEqual(['pstack:tdd', 'pstack:tdd'])
})

test('Dismiss clears the band and runs nothing', async ($, on) => {
  const runs = engine(on)

  for (const surface of SURFACES) {
    await answer($, REPLY)
    const ui = await $.ui.mount({ ...BAND, surface })
    await ui.press({ key: 'dismiss' })
    expect(await ui.find({ type: 'Text', text: /pstack/ })).toBeUndefined()
    await ui.unmount()
  }

  expect(runs).toEqual([])
})

test('the next prompt clears the band', async ($, on) => {
  engine(on)
  await answer($, REPLY)
  await $.prompt.submit({ text: 'something else', wait: false, origin: { kind: 'composer' } })

  expect(await bandText($, 'terminal')).toBeUndefined()
})

test('a survey keeps the band', async ($, on) => {
  engine(on)
  await answer($, REPLY)
  const ui = await $.ui.mount({
    ...BAND,
    surface: 'terminal',
    props: { ...BAND.props, hasSurvey: true },
  })

  expect(await ui.find({ type: 'Text', text: /pstack/ })).toBeUndefined()
  await ui.unmount()
})
