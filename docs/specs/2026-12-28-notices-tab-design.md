# kc-approval-ui notices tab design (a "Notices" tab)

Status: implemented. Date 2026-12-28.
Targets kubeclaw-core's notice grants API (`GET /v1/notice-grants`, `DELETE /v1/notice-grants/:capability`,
`DELETE /v1/notice-grants`). Everything not restated here (sessions, cookies, request checks, logs, the error envelope, the other
tabs) is unchanged and defined in `2026-11-20-approval-ui-design.md`.

## 1. Purpose

A capability may message a user directly only after that user sent `/notices on <capability>` in a direct chat. Until now the only
ways to see or end that permission were chat commands. The tab lets a signed-in user see which capabilities may message them,
where the notices arrive and when each permission ends, and turn one or all of them off.

## 2. Routes used

`GET /api/notice-grants`, `DELETE /api/notice-grants/:capability` and `DELETE /api/notice-grants`, each forwarded to the core route
of the same shape with the user's own session. Core answers for the caller only, so the BFF adds no authorization: it forwards no
query and no body, lower-cases (ASCII) and checks the capability segment before any request, and passes a `204` through as an empty
`204`. `GET /api/me` gains no flag; the tab is shown to every signed-in user, and the first list answering `404` or `405` shows
that the coordinator is too old.

## 3. What the tab never does

- It never turns a notice on, renews one or moves one. Granting needs a message only the user can send; a page that could grant
  would make "a page asked the user to click" a second way in.
- It never polls: it reads when shown, after a delete and on Refresh.
- It never builds a link, an image or a tooltip from server text, never calls `window.confirm`, and never shows more than 128
  characters of a capability, channel instance or conversation reference.
- It does not cancel messages already queued, and it says so after a turn off ("A message already on its way can still arrive").
- It does not check that a conversation still exists or name it: the stored references are shown as given.

## 4. Page behaviour

A confirmation opens in the row (or beside "Turn all off") and cancelling sends nothing. Confirm disables its buttons and ignores a
second click while the delete runs. `204` is success whether or not the row was still there, and the list is read again. A failed
delete keeps the rows and shows core's message. A generation counter and an aborted request drop a list answer that arrives after a
newer read or after the tab was left. Empty, upgrade and load-failure states have fixed texts (see `docs/features.md`).
