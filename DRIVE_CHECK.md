# Check a real drive by hand

The tests fake the drive with `NETC_VOLUME_ID`, and CI runs on machines with one disk, so no
test reads a real USB stick. This check does. Run it on Windows, Linux and macOS after a
change to `src/volume.rs`, and before a release that carries one.

## 1. Record an approval on the stick

Make a project folder on the stick, with one script in it:

```console
E:\> mkdir check && cd check
E:\check> netc init
```

Add `"postinstall": "echo check"` to `scripts` in `netc.json`, so the project has an event to
approve. Then record the decision:

```console
E:\check> netc install                     # files the project entry as pending
E:\check> netc approve-builds approve E:\check
```

## 2. Read the name netc gave it

Open `approved.json` in the netc home and find the entry keyed by the project path. Its
`volume` field is the name netc bound the approval to:

| system | file |
| --- | --- |
| Windows | `%LOCALAPPDATA%\netc\approved.json` |
| Linux | `~/.local/share/netc/approved.json` |
| macOS | `~/.local/share/netc/approved.json` |

## 3. Compare it with what the system says

The name must match the first line that gives an answer:

| system | command | the name |
| --- | --- | --- |
| Windows | `Get-Disk -Number (Get-Partition -DriveLetter E).DiskNumber` | `hw:` and the `SerialNumber`, in lower case |
| Windows, if that number is empty or the call is refused | `cmd /c vol E:` | `vol:` and the serial after `Volume Serial Number is`, in hex |
| Linux | `ls -l /dev/disk/by-id/` and find the link to the stick's device | `id:` and that link name, without a `-partN` suffix |
| Linux, if udev keeps no such link | `blkid /dev/sdX1` | `uuid:` and the `UUID` value, in lower case |
| macOS | `diskutil info /Volumes/<name>` | `uuid:` and the `Volume UUID` value, in lower case |

The last resort on every system is the device number, in hexadecimal, with no prefix.

## 4. Clean up

Remove the project folder from the stick, and run `netc approve-builds forget --stale` so the
check does not leave an entry behind.
