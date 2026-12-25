# The briefing's player

The console bundle plays voice briefings in a small player (`docs/boundary-api.md`, 「The console face」). This page
states how the tabs of one browser share one voice, and what becomes of a briefing that waits.

## What comes to the player

- **A briefing plays by itself** where it is a `summary` or a `speech` whose `plays` holds: from its first sound, or
  once it has ended done where the tab hears of it only then.
- **One more than half an hour old** does not come from the stream. Its age counts from its first sound, or from its end
  where the engine tells no first sound.
- **It is heard once in a browser.** The tabs agree which of them plays it, and the browser remembers for seven days,
  the newest 2,000, what it has played.
- **The stream resumes after the last event read.** Where the engine no longer keeps that place, it goes on from what
  is new, and what passed meanwhile does not come.

## One voice in one browser

Briefings standing in several tabs are heard one at a time, in the order their tabs asked. Each takes the browser's
one turn, a Web Lock, before it starts.

- **One without the turn** shows that it waits, and starts as the turn comes. A muted one takes no turn and waits for
  none. The page's own sounds and a live talk take no turn.
- **The turn goes on** 600 ms after a briefing ends, fails or is stopped, and at once where it is paused, muted or
  refused by the browser. In its own tab one played to its end stands in the player a second and a half more, and
  the next follows 600 ms after that.
- **A sound that makes no progress for five seconds gives its turn up,** and so does one whose data comes but that has
  not played on for thirty. It asks again once it can play: one ready but standing still at once where it had played
  on in that turn, and otherwise once each time its tab is shown.
- **One that has played all its data** does not start over, though its response stays open; a press plays it anew.
- **A sound that fails unpressed** ends its briefing with a notice. One that a freeze, another tab or a live talk
  delayed stays paused instead, and a press loads it again.
- **A sound cut off before its briefing's end was told,** as by an engine that starts again and speaks the line anew,
  stands paused behind whatever else waits, without a notice. Once the end is told done it plays by itself, whole and
  from its start, in the same tab. One that was paused as it was cut, one whose end is told during a live talk, and one
  more than half an hour old by then stay for a press instead. Told failed it goes with a notice, told stopped without
  one, and where no end reaches the tab it stays for a press. Where such a press gives no sound, a notice says so and
  the briefing goes behind whatever else waits again, so each of those can be pressed.
- **A sound that breaks only after its briefing's end was told done** starts over once by itself, and ends with a
  notice where it breaks again. It stays paused for a press instead where, with no press since, it was paused, another
  tab or a player taken off its page handed it over, a freeze stopped it or a live talk left it paused. One the browser
  refused, or that gave its turn up after the five or the thirty seconds above, stays for a press too, unless it was
  pressed and has given no sound since that press: that one starts over.
- **Without Web Locks,** as on a page served without HTTPS, each tab orders its own briefings alone and the tabs may
  sound over each other. A sound a freeze stopped stands paused until it is pressed.

## One tab plays

- **For a new briefing the tabs rank so:** the tab in a live talk, a tab that has a briefing of the same room, the tab
  looked at, one shown, a hidden one that has sounded, those whose briefing has stopped, hidden ones that never
  sounded, frozen ones.
- **For one another tab offers,** the tab in a live talk comes last.
- **A paused, refused or cut briefing keeps no room.** What waits behind it is offered to the other tabs, in order,
  and what none takes keeps its place. It is offered again as a tab opens, or as a free one is shown or thaws.
- **A tab that offers a briefing keeps it until another says it took it.** Where the winning tab goes, or says nothing
  for two seconds, the offering tab claims it anew.
- **A tab that freezes** gives up its turn and offers what nobody has heard. Once it thaws, what it had begun goes on
  in its turn and what no tab took plays there.
- **A tab that closes** offers what nobody has heard to the tabs left.
- **A briefing more than half an hour old,** counted the same way, is not heard by itself in a tab it is handed to: it
  stands paused behind every newer one. On a device that muted the briefings it goes by there without a sound instead,
  as its place comes up.

## The player taken off its page

The console takes the player off its page and puts it back where it finds a new release of the bundle.

- **What nobody has heard is kept on the page** for thirty seconds, where the next player claims it. The one playing
  ends.
- **With Web Locks it is offered to the other tabs as well,** and the next player claims it under the same offer.
  Without them it is kept on the page alone.
- **Both are done only for the account the player was made for,** as `bmo-console-people` names it: a console changes
  its login without loading its page again.

## A live talk

- **A briefing that comes new during a talk** goes to the tab that talks and passes there without a sound, and so does
  the rest of one that had begun.
- **One that has not begun and that the other tabs or a freeze delayed,** and what stands behind such a one, is kept
  paused until it is pressed.
- **A line of the talk itself** heard in another tab has no player. It is dropped after three seconds of waiting for
  another tab's voice, or where its sound stays away for fifteen, and an engine starting again ends it.

## A stop

`briefings.stopped` ends every briefing of its room, or of every room, that began to sound at or before it by the
engine's clock, wherever it stands, and none of those comes afterwards. Where the engine tells no first sound, the
briefing's end counts instead. One that began to sound after the stop is left alone, also where the stop is heard late;
one that began before it and ended after it is not. The `kind` a stop names is not read: a stop of one kind silences
the room's others too.

## The names the tabs share

Every release of the bundle uses these names alike, since tabs of different releases stand in one browser:

| Name | What |
|---|---|
| `bmo-one-voice` | the Web Lock that is the turn, and the channel the offers go over |
| `bmo-briefing` | the channel the tabs claim a briefing over |
| `bmo-briefings-heard` | the browser's record of what was played, in its local storage |
