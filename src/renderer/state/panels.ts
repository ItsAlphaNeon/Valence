// Lyrics / queue / info open in the right panel, except on the Now playing page, which has its own
// side pane for them (so the right panel stays out of the way there).

import { SETTINGS } from '@shared/ipc/settings'
import { invoke } from '../lib/ipc'
import { useLib } from './library'
import { useUi, type Panel } from './ui'

/** Which tab the Now playing page's side pane shows. */
export const NP_SIDE = 'ui.np.side'
export type NpSide = 'lyrics' | 'next' | 'info'

export const onNowPlaying = (): boolean => useUi.getState().route.view === 'nowplaying'

/** Opens a panel wherever it lives on the current page; `toggle` closes the right panel if it's already showing it. */
export function showPanel(p: Panel, toggle = false): void {
  if (onNowPlaying()) {
    const side: NpSide = p === 'queue' ? 'next' : p
    useLib.setState((s) => ({ settings: { ...s.settings, [NP_SIDE]: side } }))
    void invoke(SETTINGS.set, NP_SIDE, side)
    return
  }
  if (toggle) useUi.getState().toggleDrawer(p)
  else useUi.getState().setDrawer(p)
}
