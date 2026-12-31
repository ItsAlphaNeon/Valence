// The questions an import can stop on, in one popup.
// "Already in Your Library": an import whose songs match ones the library has waits until you say, per
// song, whether to skip it, replace your copy, or keep both. Kept copies can carry a version name
// ("Clean"), so a second edition becomes an album of its own.
// "Songs Have Different Art": files whose own pictures aren't the album cover keep them, or all get the cover.
// Opens by itself when an import starts waiting, and from Needs Review.

import { useEffect, useState } from 'react'
import { IMPORT, type ArtChoice, type ArtReview, type DuplicateAction, type DuplicateTrack, type JobInfo, type JobReview, type ReviewChoice } from '@shared/ipc/import'
import { withVersion } from '@shared/sanitize'
import { cx, duration, plural } from '../../lib/format'
import { useLib } from '../../state/library'
import { toast, useUi } from '../../state/ui'
import { Button, Modal, Segmented } from '../../components/ui'
import { attempt, fmtQuality } from './common'
import './import.css'

const ACTIONS: Array<{ value: DuplicateAction; label: string; title: string }> = [
  { value: 'skip', label: 'Skip', title: 'Keep the copy in your library and don’t import this one' },
  { value: 'replace', label: 'Replace', title: 'Import this one in place of your copy; plays, likes and playlists stay with it' },
  { value: 'keepBoth', label: 'Keep Both', title: 'Import this one next to your copy' },
]

const ART: Array<{ value: ArtChoice; label: string; title: string }> = [
  { value: 'keep', label: 'Keep Their Own Art', title: 'These songs keep the pictures in their files; the others get the album cover' },
  { value: 'cover', label: 'Use the Album Cover', title: 'Every song gets the album cover' },
]

const waiting = (j: JobInfo | undefined): JobReview | null => (j?.status === 'review' && (j.review?.duplicates || j.review?.art) ? j.review : null)

/** Shows the popup for the first job asking; more jobs line up behind it. */
export function DuplicatesHost() {
  const id = useUi((s) => s.duplicates[0])
  const job = useLib((s) => (id ? s.jobs.find((j) => j.id === id) : undefined))
  const review = waiting(job)

  // An import that just stopped to ask opens its popup. Ones left from last time stay in Needs Review.
  useEffect(
    () =>
      useLib.subscribe((s, prev) => {
        if (s.jobs === prev.jobs) return
        const before = new Map(prev.jobs.map((j) => [j.id, j.status]))
        for (const j of s.jobs) if (waiting(j) && before.has(j.id) && before.get(j.id) !== 'review') useUi.getState().askDuplicates(j.id)
      }),
    [],
  )
  // Answered or cancelled somewhere else.
  useEffect(() => {
    if (id && !review) useUi.getState().closeDuplicates(id)
  }, [id, review])

  return job && review ? <QuestionPrompt key={job.id} job={job} review={review} /> : null
}

function Side({ label, album, quality, ms, explicit, other }: { label: string; album: string; quality: string; ms: number; explicit?: boolean; other?: boolean }) {
  return (
    <div className="imp-dup-side">
      <span className="faint">{label}</span>
      <span className="ellipsis">{[album, fmtQuality(quality), duration(ms)].filter(Boolean).join(' · ')}</span>
      {explicit ? <span className="chip imp-mini warn">Explicit</span> : explicit === false && other ? <span className="chip imp-mini">Clean</span> : null}
    </div>
  )
}

function Row({ t, pick, onPick }: { t: DuplicateTrack; pick: DuplicateAction; onPick: (a: DuplicateAction) => void }) {
  return (
    <div className="imp-dup">
      <div className="imp-dup-main">
        <div className="imp-dup-title ellipsis">
          {t.title} <span className="muted">— {t.artist}</span>
        </div>
        <Side label="Importing" album={t.album} quality={t.quality} ms={t.durationMs} explicit={t.explicit} other={t.existing.explicit} />
        <Side label="In library" album={t.existing.album} quality={t.existing.quality} ms={t.existing.durationMs} explicit={t.existing.explicit} other={t.explicit} />
      </div>
      <Segmented value={pick} options={ACTIONS} onChange={onPick} label={`What to do with ${t.title}`} />
    </div>
  )
}

/** Each different picture with its songs. With `choice`, shows what the songs end up with. */
export function ArtTiles({ art, choice = 'keep' }: { art: ArtReview; choice?: ArtChoice }) {
  return (
    <div className="imp-art-tiles">
      <figure>
        <img src={art.cover} alt="" />
        <figcaption>
          <span className="imp-art-name">Album cover</span>
        </figcaption>
      </figure>
      {art.pictures.map((p) => {
        const titles = p.songs.map((s) => s.title).join(', ')
        return (
          <figure key={p.songs[0].key} className="own">
            <img src={choice === 'keep' ? p.image : art.cover} alt="" />
            <figcaption title={titles}>
              <span className="imp-art-name">{p.songs[0].title}</span>
              {p.songs.length > 1 && <span className="faint">and {p.songs.length - 1} more</span>}
            </figcaption>
          </figure>
        )
      })}
    </div>
  )
}

function QuestionPrompt({ job, review: { duplicates, art: allArt } }: { job: JobInfo; review: JobReview }) {
  const review = duplicates ?? { tracks: [], files: 0, version: undefined }
  const [picks, setPicks] = useState<Record<string, DuplicateAction>>(() => Object.fromEntries(review.tracks.map((t) => [t.key, t.suggested])))
  const [version, setVersion] = useState(review.version ?? '')
  const [artChoice, setArtChoice] = useState<ArtChoice>('keep')
  const [busy, setBusy] = useState(false)
  const close = () => useUi.getState().closeDuplicates(job.id)

  const n = review.tracks.length
  const fresh = review.files - n
  const count = (a: DuplicateAction) => review.tracks.filter((t) => picks[t.key] === a).length
  const [skip, replace, keep] = [count('skip'), count('replace'), count('keepBoth')]
  const adding = keep + fresh
  const album = review.tracks[0]?.album || 'Album'
  // Skipped songs aren't imported, so their art doesn't matter.
  const pictures = allArt?.pictures.map((p) => ({ ...p, songs: p.songs.filter((s) => picks[s.key] !== 'skip') })).filter((p) => p.songs.length) ?? []
  const art = allArt && pictures.length ? { ...allArt, pictures } : null
  const artSongs = pictures.reduce((sum, p) => sum + p.songs.length, 0)

  const submit = async () => {
    setBusy(true)
    const choice: ReviewChoice = {
      ...(duplicates && { duplicates: { picks, version: (adding && version.trim()) || undefined } }),
      ...(art && { art: artChoice }),
    }
    const ok = await attempt(IMPORT.resolveReview, [job.id, choice], 'Couldn’t continue the import')
    setBusy(false)
    if (!ok) return
    close()
    if (!duplicates) return toast(artChoice === 'keep' ? `Keeping each song’s art in “${job.title}”` : `Using one cover for “${job.title}”`, 'ok')
    const parts = [adding && `adding ${plural(adding, 'song')}`, replace && `replacing ${replace}`, skip && `skipping ${skip}`].filter(Boolean).join(', ')
    toast(skip === n && !fresh ? `Kept your library as it is` : `${parts[0].toUpperCase()}${parts.slice(1)} from “${job.title}”`, 'ok')
  }

  const cancel = async () => {
    setBusy(true)
    const ok = await attempt(IMPORT.cancel, [job.id], 'Couldn’t cancel the import')
    setBusy(false)
    if (!ok) return
    close()
    toast(`Skipped “${job.title}”`)
  }

  return (
    <Modal
      title={duplicates ? 'Already in Your Library' : 'Songs Have Different Art'}
      width={760}
      onClose={close}
      footer={
        <>
          <Button kind="ghost" className="btn-danger" disabled={busy} onClick={() => void cancel()}>
            Don’t Import
          </Button>
          <span className="grow" />
          <Button kind="ghost" disabled={busy} onClick={close} title="It waits in Import → Needs Review">
            Decide Later
          </Button>
          <Button kind="primary" disabled={busy} onClick={() => void submit()}>
            Continue
          </Button>
        </>
      }
    >
      {duplicates && (
        <p className="muted imp-dup-intro">
          {plural(n, 'song')} from “{job.title}” {n === 1 ? 'is' : 'are'} already in your library.
          {fresh > 0 && ` The other ${fresh === 1 ? 'song' : fresh} will be added either way.`}
        </p>
      )}
      {n > 1 && (
        <div className="imp-dup-all">
          <span className="muted">All songs</span>
          {ACTIONS.map((a) => (
            <Button key={a.value} small title={a.title} onClick={() => setPicks(Object.fromEntries(review.tracks.map((t) => [t.key, a.value])))}>
              {a.label}
            </Button>
          ))}
        </div>
      )}
      {duplicates && (
        <div className="imp-dups">
          {review.tracks.map((t) => (
            <Row key={t.key} t={t} pick={picks[t.key]} onPick={(a) => setPicks((p) => ({ ...p, [t.key]: a }))} />
          ))}
        </div>
      )}
      {art && (
        <section className={cx('imp-art', duplicates && 'with-dups')}>
          {duplicates && <h3>Songs have different art</h3>}
          <p className="muted imp-dup-intro">
            {plural(artSongs, 'song')}
            {!duplicates && ` in “${job.title}”`} {artSongs === 1 ? 'has its' : 'have their'} own art instead of the album cover.
          </p>
          <Segmented value={artChoice} options={ART} onChange={setArtChoice} label="Which art to use" />
          <ArtTiles art={art} choice={artChoice} />
        </section>
      )}
      {duplicates && adding > 0 && (
        <label className="field imp-dup-version">
          <span>Version name</span>
          <input value={version} onChange={(e) => setVersion(e.target.value)} placeholder="Optional, e.g. Clean" maxLength={60} spellCheck={false} />
          <span className="faint">
            {version.trim() ? `Added songs go in their own album, like “${withVersion(album, version.trim())}”.` : keep ? 'Without a name, both copies end up in the same album.' : 'Puts the added songs in an album of their own.'}
          </span>
        </label>
      )}
    </Modal>
  )
}
