# Troubleshooting

## The other device does not appear in Nearby

DexDrop finds devices with mDNS/DNS-SD (the same mechanism as AirPlay and
network printers) on the local network, and with Bluetooth when they are
on no network in common. Check, in this order:

0. **Not on the same network? Bluetooth on.** Devices on different
   networks, or on none, find each other over Bluetooth. With Bluetooth
   off, Android asks once (*Allow*) when DexDrop starts; after that it is
   not asked again for a day. Turn it on in Quick Settings and the device
   list fills at once. To then send directly, both phones need **Wi-Fi
   on** (no network has to be joined): when it is off, DexDrop opens
   Android's Wi-Fi switch and goes on as soon as it is turned on.

1. **Both devices run DexDrop and are visible.** Settings → *Visible to nearby
   devices* must be on for the device you want to send *to*. Sending works
   either way.
2. **Same network.** Both on the same Wi-Fi or wired network. A phone on
   mobile data, or a laptop on a different Wi-Fi band that the router
   isolates, is not on the same network.
3. **Guest networks and "client isolation".** Many guest Wi-Fi networks,
   hotels, offices and some mesh routers block devices from seeing each
   other. Discovery cannot work there; the devices cannot reach each other
   directly either. Use a network without isolation (or a phone hotspot).
4. **VPNs.** A VPN can route local traffic away from the network. Pause it
   or allow local network access in its settings.
5. **Firewalls.** DexDrop needs UDP port 5353 (mDNS) and one TCP port it
   chooses when it starts (shown by `dexdrop receive`, or set a fixed one
   with `DEXDROP_PORT`). Windows asks the first time: allow *Private
   networks*. On Linux, open them in `ufw`/`firewalld` if enabled.
6. **Permissions.**
   - *iOS:* Settings → Privacy & Security → Local Network → DexDrop on.
   - *macOS:* System Settings → Privacy & Security → Local Network →
     DexDrop on.
   - *Android:* nothing to allow; DexDrop uses the system's own discovery
     (NsdManager) and keeps Wi-Fi awake while it looks.

If discovery still fails, **scan the QR code**: on the receiving device
tap *Receive* (or *Show my code* on Home, which appears once nobody turns
up), and on the sending device scan it, or type the 8-character code
(*Enter a code* on Home, or *Use a code* in the device list). The code
sends as soon as its last character is typed. The QR code and the
invitation carry the receiver's addresses and its internet key, so they
work where discovery is blocked; a code needs discovery to find the
device it belongs to, so prefer the QR code on such networks.

Discovery that stops (a network change, a phone back from the background)
starts again on its own: at once when the app comes back or the network
changes, otherwise after a few seconds, then less often (up to a minute).
A device that misses a few announcements stays listed for a few seconds
instead of blinking out.

## "The device could not be reached"

The device was found but a direct connection failed: usually client
isolation, a firewall blocking the TCP port, or one device switched
networks. DexDrop retries on its own: quickly at first, then once a
minute for an hour, and at once when the device shows up again nearby,
the network changes, or the app comes back to the foreground. *Retry*
does the same right away.

## A transfer stopped

- **Interrupted, retrying:** the connection dropped (Wi-Fi blip, sleep).
  Nothing to do; it continues from the last verified chunk.
- **Interrupted, not retrying:** after several failed attempts it waits for
  you. Press *Retry*. Verified data is kept, so nothing is sent twice.
- **"This device ran out of storage space":** free space on the receiving
  device, then ask the sender to press *Resume*. The verified part is kept.
- **Paused by the other device:** the other side paused; it resumes from
  there.
- **Closed the app mid-transfer:** reopen it; the transfer is listed as
  interrupted and *Retry* (on the sender) continues it.

## A file failed

Each file is verified with BLAKE3 before it is saved. Messages you may see:

- *The file changed or was removed on the sending device* – it was edited,
  moved or deleted while being sent. Send it again.
- *The received data did not pass verification* – it was requested again
  once and still did not match. Check the sending device's storage.
- *The file could not be saved on the receiving device* – permissions or a
  name that clashes with a folder. Only that file fails; the rest of the
  transfer goes on.

A file that fails is never saved, not even partly.

## Where are my files?

Settings › Receiving › *Save to* shows where.

- *Computers:* your Downloads folder, unless you chose another folder
  there (*Use the Downloads folder* goes back). *Show in folder* opens it.
- *Android:* your phone's Downloads (on Android 10 and older, DexDrop's own
  storage). *Share or save* on a finished transfer sends them elsewhere.
- *iPhone and iPad:* the Files app, *On My iPhone › DexDrop*. *Share or
  save* puts them in Photos or another app.
- Names that already exist are never overwritten unless you chose
  *Replace* (and confirmed). By default you get `name (1).ext`.

## Checking a device's identity

Both devices show the same 6-digit **verification number** while
connected. If they differ, someone may be between the devices: decline the
transfer. Each device's ID (`k3xq-7m2d-p9ra`) is shown in Settings and on
incoming requests.

## Android in this build

The Android app builds and can send and receive with codes, invitations and
addresses, but finding nearby devices automatically needs a native
component that the current Native Shell packaging cannot include yet. Use a
code or an invitation.

## Reporting a problem

Settings → *Export diagnostics* produces a short report with no file names,
paths, contents or keys. Include it with the steps you took.
