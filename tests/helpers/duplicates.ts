import type { ImportQueueImpl } from '@main/import/queue'
import type { DuplicateAction, DuplicateReview } from '@shared/ipc/import'

/** Answers every waiting "Already in Your Library" question (as suggested, unless `action` says otherwise). */
export async function answerDuplicates(queue: ImportQueueImpl, action?: DuplicateAction, version?: string): Promise<DuplicateReview[]> {
  const asked: DuplicateReview[] = []
  for (const j of queue.list()) {
    const d = j.status === 'review' ? j.review?.duplicates : undefined
    if (!d) continue
    asked.push(d)
    queue.resolveReview(j.id, { duplicates: { picks: Object.fromEntries(d.tracks.map((t) => [t.key, action ?? t.suggested])), version } })
  }
  await queue.idle(50)
  return asked
}
