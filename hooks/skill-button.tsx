import { atom, read, update } from 'claude-code'
import type { Register } from 'claude-code'

import type { Suggestion } from '../types'

const suggestion = atom({ plugin: 'shhtack', key: 'suggestion' } as const, null)

const SKILL_LINE = /^Skill: \/(?<command>pstack:[a-z0-9-]+) — (?<why>\S.*)$/

function finalSkillLine(answer: string): Suggestion | null {
  const lines = answer.trimEnd().split('\n')
  const last = lines.pop() ?? ''
  const fences = lines.filter(line => /^\s*(```|~~~)/.test(line)).length
  const groups = fences % 2 === 0 ? SKILL_LINE.exec(last)?.groups : undefined

  return groups?.command && groups.why ? { command: groups.command, why: groups.why } : null
}

export const register: Register = on => {
  on('turn.complete', async ($, e, next) => {
    if (e.agentId !== undefined) {
      return next(e)
    }

    const found = e.reason === 'answer' ? finalSkillLine(e.answer) : null
    const commands = found ? await $.command.list() : []
    const named = commands.filter(command => command.name === found?.command)
    const isPstack = named.length === 1 && named[0]?.plugin === 'pstack'
    await update($, suggestion, () => (isPstack ? found : null))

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
    const beneath = await next(e)

    return (
      <Box flexDirection="column">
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
        {beneath}
      </Box>
    )
  })
}
