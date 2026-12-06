export type Suggestion = { command: string; why: string }

declare module 'claude-code' {
  interface PluginState {
    shhtack: { suggestion: Suggestion | null }
  }
}
