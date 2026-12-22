# Page state copies

Some of a person's state lives only in the storage of the desktop app's page: drafts, unsent text and attachments, queued messages, inline comments, pins, shortcuts and the like. The page copies it here, one way, so that the app that replaces it can read it once. The page stays the only owner: it never reads a value back. The writer is `packages/ui/src/sync/page-state-copy.ts`.

## Storage

`<data dir>/page-state/<sha256 of the user>/<profile>/<sha256 of the key>.item`, directories 0700, files 0600. A profile is a random id kept in one page storage. An item file is one JSON line (`key`, `digest`, `bytes`, `savedAt`, `order`) followed by the value, replaced atomically. No file depends on another: one that is cut off or has no readable first line is left out of the list, so the page's next comparison writes it again; one altered inside its value is found when it is read. `profile.json` holds the time of the last change, the page's origin and whether it is on this computer; without it the newest item gives the time.

`<sha256 of the key>.note` says one of two things about a key. `removed` keeps the number of a removal for an hour, so that a request that comes late cannot bring the value back. `missed` means that the value changed at `at` and could not be copied; the item beside it, if there is one, is older. The next value or removal that is taken ends the mark.

Every write carries a number that must exceed all earlier ones for its key. The page takes the larger of its clock and the highest number it has seen, `order` of the list included.

Limits: 45 MB per item, 2000 items and 512 MB per profile, 1 GB per user over all profiles (refused, nothing is deleted for it), 20 profiles per user. A further profile replaces the one unchanged for longest.

Accounts are never removed, only archived, and archiving removes no files, so a user's copies stay.

**Content.** Drafts and queued messages hold whatever a person typed, and Browser tab addresses and the custom voice address (`openaiCompatibleUrl`) can contain tokens a person put there. Treat the folder like the page storage it copies: never log a value, never show one to another user, and expect it in backups of the data directory.

## Routes

The user is always `req.principal`. `X-DevRyan-State-Owner` (the URI-encoded principal id) must name the same user, otherwise the answer is 409: a page left open must not write for the next user.

- `GET /api/page-state`: `{ profiles: [{ id, changedAt, origin, local }] }`, newest first. `origin` is the page's address and `local` whether its last write came directly from this computer; null when unknown.
- `GET /api/page-state/:profile`: `{ items: [{ key, digest, bytes, savedAt, missedSince? }], order }`, without values. An item that was never copied has only `key` and `missedSince`.
- `GET /api/page-state/:profile/item?key=`: `{ key, value, missedSince? }`, 404 when absent or damaged.
- `POST /api/page-state/:profile` `{ key, value, order, origin }`: replaces one item, `value: null` removes it, `missed: true` in place of a value marks it. 204; 412 with the `order` to exceed when the number is not newer; 413 when the item is too large or a limit is reached.

## What the reader must do

- Read once, at the new app's first start.
- **Origins.** Take the newest profile with `local: true` without asking only if it is the only one that has items. Otherwise offer the profiles with their address and time and let the person choose: another computer's desktop app can use this host, and an old app that had to change its port started a new, empty storage, so the newest is not always the right one.
- **Marks.** Never present an item with `missedSince` as current. Say that it changed at that time and was not copied, and offer the older value, if there is one, as older.
- **Queued messages** arrive **held**, for the person to send. The old app may have sent one after its last copy, so none may be sent by itself, whatever the session's status is and also after a restart. Slice E2-3 must have the test `a queued message read from the page state copy is held until the person sends it`; nothing in this package can enforce the rule.
- Delete nothing here until the person's state is stored in the new app.
- Expect the copy to miss the last seconds before the old app closed, and attachments added then.

Keys and values are the page's own storage entries, as text: `devryan_chat_drafts`; `devryan_chat_input_draft_<session>` and `devryan_chat_confirmed_mentions_<session>` (`draft_<id>` for a new chat); `message-queue-store`; `devryan-inline-comment-drafts`; `manual-browser-tabs-store`; `oc.sessions.pinned`, `.groupCollapse`, `.groupOrder`; the spoken-reply settings by their names. Stores are `{ state, version }`. Two are not taken as they are: `ui-store` carries only `shortcutOverrides`, and `composer-attachments/<composer>` is the list of attachment records from IndexedDB.
