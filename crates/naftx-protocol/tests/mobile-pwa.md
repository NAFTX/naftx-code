# Mobile PWA smoke test

Run the daemon on a free loopback port with a temporary `NAFTX_HOME` and the
scripted `FakeAgent`. The `TestDaemon::launch` fixture in [daemon.rs](daemon.rs)
shows how to call `Daemon::bind_with` with that backend. Create a disposable Git
repository with an initial commit and create a thread for it through the API.

1. Issue a pairing code with the daemon's local client. Open its web address
   with `#pair=<code>` in a mobile-sized browser using a clean profile. Check
   that the code is prefilled and the fragment is removed. Pair and open the
   thread, then refresh to check that the pairing persists.
2. Tap **Start Claude** and send `hello`. The thread should show your prompt and
   the agent's finished `Hello, world.` reply. Both should also appear in the
   other client. Create or delete a thread, or add or delete a message, from
   that client and check that the phone updates without reloading.
3. Send `edit` and verify the partial reply, the pending tool call and the
   approval banner. Return to the thread list and tap **Review** in the banner
   to jump to the request. Tap **Reject once** and check for the failed tool
   status and the finished reply. Repeat with **Allow once** and check for the
   completed tool status. The banner should disappear after each answer.
4. Send `wait` and tap **Cancel turn**. Send another prompt to verify that the
   same session still works, then tap **Stop session**. Confirm that another
   client can start a session and the phone picks it up.
5. Disconnect the browser while a turn is in progress. Start `edit` or answer
   its approval from the other client. Reconnect and verify that the persisted
   messages, tool status and pending requests match the daemon. A WebSocket
   proxy can drop one numbered `agent` event during an `edit` turn. Check
   that the next numbered event causes a GET of that session's `/agent`
   snapshot and that the request or resolution still appears once.
6. With a scripted agent reply, check headings, lists, fenced code, inline
   formatting and an HTTPS link. Include a raw HTML tag, a Markdown image and a
   link with a `javascript:` destination. The HTML should display as text,
   the image should stay text, and the unsafe link should be inert. The HTTPS
   link should open only when tapped.
7. In a narrow viewport, scroll a long transcript and focus the composer.
   Check that the header and approval banner stay in view, long commands wrap
   and all choice buttons are reachable. On a paired phone, check this with
   the on-screen keyboard open and in both orientations.
