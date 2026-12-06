import type { Register } from 'claude-code'

import { register as skillButton } from './skill-button'
import { register as statusLine } from './statusline'

// The status line registers first so its band hook sits above the skill button's and always sees the view.
export const register: Register = (on, options) => {
  statusLine(on, options)
  skillButton(on, options)
}
