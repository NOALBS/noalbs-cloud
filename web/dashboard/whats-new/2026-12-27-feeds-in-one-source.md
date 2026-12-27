---
title: Play every feed in one OBS source
summary: Choose a source, and NOALBS plays the feed of whichever server is in use in it. Feeds shared with you now join your stream servers on their own.
image: images/2026-12-27-feeds-in-one-source.webp
image_alt: A stream server's settings with its video feed set to play in the OBS source Backpack camera
---

Until now, every feed needed its own source and scene in OBS. Now one source can do: open **Stream servers**, select
a server and choose your camera's source under **Play in this source**.
While that server is in use, NOALBS plays its feed there. Your overlays, filters and layout stay as they are.

## When a friend takes over

Choose the same source for a friend's shared feed. When your own stream drops and theirs is live, their video plays in
your source. When they stop, or the share ends, NOALBS puts back what you had. The order of your stream servers
decides who goes first.

Works with **Media Source** and **VLC Video Source**, and with the **IRL Source** and **Smooth Media Source** plugins.
It needs OBS 30 or newer. If you change the source in OBS while a feed plays in it, NOALBS leaves it alone until
another server is in use.

## Feeds moved to Stream servers

The separate Feeds page is gone. A server's feed is now in the server's own settings, and the rest are listed below
your servers.

When you accept a shared feed, NOALBS now adds it to the end of your stream servers and turns it on. You can turn it
off there, or move it up to use it sooner. Feeds you accepted earlier stay as they were.
