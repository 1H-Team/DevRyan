# Page state copies

Some of a person's state lives only in the storage of the desktop app's page: drafts, unsent text and attachments, queued messages, inline comments, pins, shortcuts and the like. The page copies it here, one way, so that the app that replaces it can read it once. The page stays the only owner: it never reads a value back. The writer is `packages/ui/src/sync/page-state-copy.ts`.

## Storage

`<data dir>/page-state/<sha256 of the user>/<profile>/<sha256 of the key>.item`, directories 0700, files 0600. A profile is a random id kept in one page storage. An item file is one JSON line (`key`, `digest`, `bytes`, `savedAt`) followed by the value, replaced atomically. No file refers to another: a damaged or cut-off one is left out of the list, so the page's next comparison writes it again. `profile.json` holds the time of the last change; without it the newest item counts.

Limits: 45 MB per item, 2000 items and 512 MB per profile, 20 profiles per user. A further profile replaces the one unchanged for longest.

Accounts are never removed, only archived, and archiving removes no files, so a user's copies stay.

## Routes

The user is always `req.principal`. `X-DevRyan-State-Owner` (the URI-encoded principal id) must name the same user, otherwise the answer is 409: a page left open must not write for the next user.

- `GET /api/page-state`: `{ profiles: [{ id, changedAt }] }`, newest first.
- `GET /api/page-state/:profile`: `{ items: [{ key, digest, bytes, savedAt }] }`, without values.
- `GET /api/page-state/:profile/item?key=`: `{ key, value }`, 404 when absent or damaged.
- `POST /api/page-state/:profile` `{ key, value }`: replaces one item, `value: null` removes it. 204; 413 when the item is too large or the profile is full.

## What the reader must do

- Read once, at the new app's first start, and take the newest profile.
- Bring in queued messages **held**, for the person to send. The old app may have sent one after its last copy, so none may be sent by itself.
- Delete nothing here until the person's state is stored in the new app.
- Expect the copy to miss the last seconds before the old app closed, and attachments added then.

Keys and values are the page's own storage entries, as text: `devryan_chat_drafts`; `devryan_chat_input_draft_<session>` and `devryan_chat_confirmed_mentions_<session>` (`draft_<id>` for a new chat); `message-queue-store`; `devryan-inline-comment-drafts`; `manual-browser-tabs-store`; `oc.sessions.pinned`, `.groupCollapse`, `.groupOrder`; the spoken-reply settings by their names. Stores are `{ state, version }`. Two are not taken as they are: `ui-store` carries only `shortcutOverrides`, and `composer-attachments/<composer>` is the list of attachment records from IndexedDB.
