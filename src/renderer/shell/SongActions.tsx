// What you can do with the song that's playing. On the Now playing page these take the place of the
// player bar's cover and title, which the page already shows in full.

import { LIB } from '@shared/ipc/library'
import { errorMessage, invoke, revealLabel } from '../lib/ipc'
import { usePlayer } from '../state/player'
import { useCurrentTrack } from '../state/current'
import { useLib } from '../state/library'
import { albumRoute, navigate, toast, useUi } from '../state/ui'
import { IconButton, showMenu } from '../components/ui'
import { HeartButton } from '../components/Heart'

export function SongActions() {
  const cur = usePlayer((s) => s.state?.current)
  const hash = usePlayer((s) => s.currentArtHash)
  const track = useCurrentTrack()
  const playlists = useLib((s) => s.playlists).filter((p) => p.kind !== 'smart')
  if (!cur) return null
  const game = track?.hqRip ? track.ripGame : null
  const addTo = (e: React.MouseEvent) => {
    if (!track) return
    showMenu(e, [
      { label: 'New playlist…', icon: 'plus', onClick: () => window.dispatchEvent(new CustomEvent('valence:new-playlist', { detail: [track.id] })) },
      ...(playlists.length ? [{ separator: true } as const] : []),
      ...playlists.map((p) => ({
        label: p.name,
        icon: 'playlist' as const,
        onClick: () => void invoke(LIB.addToPlaylist, p.id, [track.id]).then(() => toast(`Added to “${p.name}”`, 'ok'), (err) => toast(errorMessage(err), 'error')),
      })),
    ])
  }
  const options = (e: React.MouseEvent) =>
    showMenu(e, [
      ...(track?.albumId != null ? [{ label: 'Go to album', icon: 'albums' as const, onClick: () => navigate(albumRoute(track.albumId!, track.hqRip)) }] : []),
      game
        ? { label: 'Go to game', icon: 'rips' as const, onClick: () => navigate({ view: 'game', game }) }
        : { label: 'Go to artist', icon: 'artists' as const, onClick: () => navigate({ view: 'artist', artist: track?.albumArtist || cur.artist }) },
      {
        label: 'View artwork',
        icon: 'image',
        onClick: () => useUi.getState().openArt({ hash, url: hash ? undefined : cur.artUrl, albumId: track?.albumId, title: cur.album || cur.title, sub: cur.artist }),
      },
      ...(track ? [{ label: 'Edit lyrics', icon: 'lyrics' as const, onClick: () => useUi.getState().editLyrics(track.id) }] : []),
      ...(track ? [{ label: revealLabel, icon: 'folder' as const, onClick: () => void invoke(LIB.reveal, track.id) }] : []),
      { separator: true },
      { label: 'Equalizer', icon: 'eq', onClick: () => navigate({ view: 'settings', section: 'playback' }) },
    ])
  return (
    <div className="pb-actions">
      {track && <HeartButton target={{ kind: 'track', id: track.id }} liked={track.liked} size={22} />}
      <IconButton icon="playlistAdd" size={22} title="Add to playlist" disabled={!track} onClick={addTo} />
      <IconButton icon="info" size={22} title="Get Info" disabled={!track} onClick={() => track && useUi.getState().openGetInfo([track.id])} />
      <IconButton icon="more" size={22} title="More options" onClick={options} />
    </div>
  )
}
