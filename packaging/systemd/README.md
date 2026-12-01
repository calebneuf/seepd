# Running seepd under systemd

The units here start seepd at boot and restart it if it ever stops. seepd is
built to lose power at any moment: downloads resume from the last verified
chunk, the database is SQLite in WAL mode, and a file is flushed to disk
before it is marked complete.

`seepd-edge.service` is for the slow-link machine (the Pi in the van).
`seepd-hub.service` is the same thing for the hub.

## Install (edge, on Raspberry Pi OS or any systemd Linux)

```sh
# 1. The binary (aarch64 build for a Pi 4/5).
sudo install -m 755 seepd /usr/local/bin/seepd

# 2. A system user that owns the data directory.
sudo useradd --system --home-dir /var/lib/seepd --shell /usr/sbin/nologin seepd
sudo install -d -o seepd -g seepd /var/lib/seepd

# 3. The unit.
sudo install -m 644 seepd-edge.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now seepd-edge

# 4. Pair once, with the line `seepd hub pair` printed on the hub.
sudo -u seepd SEEPD_CONFIG=/var/lib/seepd/seepd.toml seepd edge pair seepd1...
```

The running edge notices the pairing within 30 seconds. Then open
`http://<the Pi>:8791` from any device on the van's network.

Config is optional: without `/var/lib/seepd/seepd.toml` the defaults apply.
To change settings, write one with
`sudo -u seepd SEEPD_CONFIG=/var/lib/seepd/seepd.toml seepd config init`, edit
it, and `sudo systemctl restart seepd-edge`.

Check on it with `systemctl status seepd-edge` and `journalctl -u seepd-edge -f`.

## Using a USB SSD (recommended)

Mount the SSD at `/var/lib/seepd` so the library and database never touch the
SD card. The unit waits for that mount before starting.

```sh
sudo mkfs.ext4 -L seepd /dev/sda1          # erases the SSD
echo 'LABEL=seepd /var/lib/seepd ext4 defaults,noatime,nofail 0 2' | sudo tee -a /etc/fstab
sudo mount /var/lib/seepd
sudo chown seepd:seepd /var/lib/seepd
```

`nofail` lets the Pi still boot (and stay reachable over SSH) if the SSD is
unplugged; seepd just waits for it.

## Pulling the plug safely

With the data on the SSD, make the SD card read-only so the OS itself can't
be corrupted: `sudo raspi-config` → Performance Options → Overlay File
System → enable (and make the boot partition read-only when asked). Reboot.
After that, cutting power is as safe as a clean shutdown. Turn the overlay
off again before installing updates.
