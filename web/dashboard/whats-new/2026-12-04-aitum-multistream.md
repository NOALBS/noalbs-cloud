---
title: Stream to more destinations with Aitum Multistream
summary: Pick which Aitum destinations go live with your main OBS stream. See their status and bitrate on the Live page, and start or stop individual destinations from the dashboard or chat.
image: images/2026-12-04-aitum-multistream.webp
image_alt: The Aitum Multistream card on the Live page with two destinations live and a backup destination off
---

If you use **Aitum Multistream** or **Aitum Stream Suite** in OBS, NOALBS Cloud can start and stop your
destinations with your main stream. It's off by default. To turn it on, open a switcher's **Settings**, find
**Aitum Multistream**, and turn on **Enable Aitum Multistream controls**. You'll need Aitum Multistream
**1.0.9 or newer**, or Aitum Stream Suite, in OBS.

On the **Live** page, turn on the toggle next to each destination you want to start with the main stream. Only
the destinations you pick start automatically, including when you use `!start` in chat. When the main stream
stops, NOALBS stops all active Aitum destinations it can see, even ones you started by hand. That includes
automatic stops and stops after a raid.

The same card shows which destinations are live and their bitrate, including vertical destinations when OBS
reports their stats. Use **Start** or **Stop** to control one destination, or type `!aitumstart <name>` or
`!aitumstop <name>` in chat. Use the full destination name, including any spaces. Both commands are admin-only
by default.

Stopping a destination from NOALBS skips the OBS confirmation popup for horizontal and current Vertical Canvas
outputs. Starting can still ask for confirmation in OBS if **Show confirmation dialog when starting streams**
is on. If it does, confirm the start in OBS, or turn off that option in OBS to skip future prompts.
