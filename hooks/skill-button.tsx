import { atom, read, update } from 'claude-code'
import type { Register } from 'claude-code'

import type { Suggestion } from '../types'

const suggestion = atom({ plugin: 'shhtack', key: 'suggestion' } as const, null)

const SKILL_LINE = /^Skill: \/(?<command>pstack:[a-z0-9-]+) — (?<why>\S.*)$/

function lastSkillLine(answer: string): Suggestion | null {
  for (const line of answer.split('\n').reverse()) {
    const groups = SKILL_LINE.exec(line.trim())?.groups
    if (groups?.command && groups.why) {
      return { command: groups.command, why: groups.why }
    }
  }

  return null
}

export const register: Register = on => {
  on('turn.complete', async ($, e, next) => {
    if (e.agentId !== undefined) {
      return next(e)
    }

    const found = e.reason === 'answer' ? lastSkillLine(e.answer) : null
    const commands = found ? await $.command.list() : []
    const isKnown = commands.some(command => command.name === found?.command)
    await update($, suggestion, () => (isKnown ? found : null))

    return next(e)
  })

  on('prompt.submit', async ($, e, next) => {
    await update($, suggestion, () => null)

    return next(e)
  })

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const shown = await read($, suggestion)
    if (shown === null || e.props.hasSurvey) {
      return next(e)
    }

    const { Box, Button, Text } = $.ui.resolve(e)

    return (
      <Box>
        <Text>
          💡 /{shown.command} — {shown.why}{' '}
        </Text>
        <Button
          key="run"
          label="Run"
          variant="primary"
          onPress={async () => {
            await update($, suggestion, () => null)
            await $.command.run({ command: shown.command })
          }}
        />
        <Button
          key="dismiss"
          label="Dismiss"
          role="dismiss"
          onPress={() => update($, suggestion, () => null)}
        />
      </Box>
    )
  })
}
