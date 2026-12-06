import { expect, test } from 'claude-code/testing'
import type { Engine } from 'claude-code/testing'
import type { On } from 'claude-code'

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

function engine(on: On): string[] {
  const runs: string[] = []
  on('command.list', () => ({
    value: [
      { name: 'pstack:tdd', description: 'tdd', source: 'plugin', plugin: 'pstack' },
      { name: 'pstack:teach', description: 'teach', source: 'plugin', plugin: 'pstack' },
    ],
  }))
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
  await answer($, 'Skill: /pstack:tdd — first\nmore text\nSkill: /pstack:teach — second')

  expect(await bandText($, 'terminal')).toBe('💡 /pstack:teach — second ')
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
