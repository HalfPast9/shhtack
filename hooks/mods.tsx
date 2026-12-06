import type { Register } from 'claude-code'

import { register as skillButton } from './skill-button'
import { register as statusLine } from './statusline'

export const register: Register = (on, options) => {
  statusLine(on, options)
  skillButton(on, options)
}
