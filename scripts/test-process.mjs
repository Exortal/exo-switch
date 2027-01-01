// Only test processes inherit these overrides. The router gets a separate, minimal environment.
export const noGitPrompts = {
  GIT_TERMINAL_PROMPT: '0',
  GCM_INTERACTIVE: 'never',
  GCM_GUI_PROMPT: 'false'
};

export function testProcess() {
  return { windowsHide: true, env: { ...process.env, ...noGitPrompts } };
}
