# Packaging Rawsight (macOS, Apple Silicon)

## Build / Build

```bash
packaging/build_app.sh   # -> target/Rawsight.app  (ad-hoc signed)
packaging/make_dmg.sh    # -> target/Rawsight.dmg  (app + /Applications symlink)
```

Version comes from `app/Cargo.toml`. Icon: replace `AppIcon-1024.png` (1024 px, macOS grid, transparent corners), then run `packaging/make_icon.sh` to regenerate `AppIcon.icns` (committed). `Logo-vector.svg` is the editable vector of the mark.

## Install / Cài đặt

Open the DMG and drag **Rawsight** onto **Applications**.
Mở file DMG, kéo **Rawsight** vào **Applications**.

## First launch / Lần đầu mở

The app is ad-hoc signed (not notarized), so Gatekeeper blocks a plain double-click on a downloaded copy: **right-click → Open → Open** (once).
App chỉ ký ad-hoc (chưa notarize) nên lần đầu hãy **chuột phải → Open → Open**. Nếu vẫn bị chặn: System Settings → Privacy & Security → *Open Anyway*, hoặc `xattr -dr com.apple.quarantine /Applications/Rawsight.app`.

## Default app for .IIQ / Đặt làm app mặc định cho .IIQ

Finder → select an `.IIQ` file → **Get Info** (⌘I) → **Open with** → choose Rawsight → **Change All…**.
Finder → chọn file `.IIQ` → ⌘I → **Open with** → Rawsight → **Change All…**.

Rawsight is registered as *Alternate* viewer for IIQ (`com.phaseone.raw-image`), Sony ARW (`com.sony.arw-raw-image`), JPEG and TIFF, so it shows up under right-click → **Open With** without taking over any default.
