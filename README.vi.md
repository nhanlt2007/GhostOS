# GhostOS

[![CI](https://github.com/nhanlt2007/GhostOS/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/nhanlt2007/GhostOS/actions/workflows/check.yml) [![Rust](https://img.shields.io/badge/Rust-1.88%2B-b7410e?logo=rust&logoColor=white)](Cargo.toml) [![MIT License](https://img.shields.io/badge/License-MIT-26855b)](LICENSE) [![macOS / APFS CoW](https://img.shields.io/badge/macOS-APFS%20CoW-1769aa?logo=apple&logoColor=white)](docs/performance.md)

**GhostOS giúp bạn hoàn tác thay đổi của AI lập trình trên macOS bằng cơ chế copy-on-write.**

Trước mỗi thao tác do GhostOS thực hiện, chương trình lưu trạng thái dự án, kể cả tệp chưa commit hoặc Git chưa theo dõi. Khi AI sửa hỏng mã, xóa nhầm tệp hoặc chạy lệnh bị treo, `ghost rewind 1` dừng nhóm tiến trình đang chạy của GhostOS và khôi phục tệp về trước bước 1.

[English](README.md) · [Cách chạy lại demo](docs/demo.md) · [Bảo mật](SECURITY.md) · [Hiệu năng](docs/performance.md) · [Thay đổi](CHANGELOG.md)

![GhostOS khôi phục thư mục src bằng Enter](assets/demo_preview.gif)

Thử `ghost demo --ui` trong dự án tạm. Chọn bước 2 và nhấn Enter để khôi phục. Lệnh `ghost rewind` dừng nếu nội dung đã thay đổi sau thao tác cuối. Hãy xem `ghost diff 1` trước khi dùng `ghost rewind 1` vì lệnh chỉ định bước sẽ loại bỏ mọi thay đổi về sau.

Dùng `ghost checkpoint` trước khi cho trình soạn thảo sửa tệp. Mở `ghost ui` để xem diff và nhấn Enter để khôi phục. Dùng `ghost race` thử ba phương án sửa một tệp với Ollama cục bộ. Xem [cấu hình MCP và phạm vi hỗ trợ](README.md#mcp) cùng [số đo v1.0.0](RESULTS.md).

### Windows

Dùng thư mục dự án riêng trên NTFS cục bộ. Thử `cargo run --locked --release -p ghost-cli -- demo` trong PowerShell để kiểm tra sửa tệp và khôi phục trong thư mục tạm. Windows hỗ trợ Guarded, kế hoạch có SHA-256 và MCP. ConPTY chỉ nhận một số lệnh cơ bản. Chưa hỗ trợ `race` trên Windows. Xem [giới hạn](SECURITY.md#windows) và [số đo trên APFS](RESULTS.md#incremental-checkpoints-on-apfs).

### Demo sửa module Rust từ v0.4.0

![Qwen viết mô-đun Rust còn thiếu, 36 test thành công và GhostOS khôi phục dự án về trước bước sửa.](docs/repair.gif)

*Trong lượt chạy Ollama cục bộ này, `qwen2.5:7b` sửa lỗi biên dịch. GhostOS tạo snapshot APFS CoW trong **23 ms** và hoàn tác trong **3 ms**. [Chạy lại demo](docs/demo.md).*

> [!WARNING]
> **v1.0.0 đang được kiểm thử trên Apple Silicon.** Chỉ thử trong bản sao riêng và giữ bản sao lưu độc lập. Rewind đưa cả thư mục được quản lý về trước bước đã chọn. Các thay đổi về sau, kể cả tệp bạn tự tạo, sẽ bị loại bỏ. Rewind không khôi phục lịch sử Git, thao tác trên ứng dụng khác hay dữ liệu đã gửi qua mạng.

## Thử ngay khi chưa có mô hình

Cần Rust 1.88 trở lên cho TUI, Cargo và Xcode Command Line Tools. Nếu đã có bản chạy cục bộ, bắt đầu từ dòng cuối.

```sh
cargo build --locked --release -p ghost-cli
cp "${CARGO_TARGET_DIR:-target}/release/ghost" ./ghost
./ghost demo
```

Demo ngoại tuyến sửa README ở bước 1 rồi xóa nhầm `src/main.rs` ở bước 2. GhostOS phát hiện tệp bị mất, khôi phục nó và kiểm tra SHA-256. README vẫn giữ thay đổi từ bước 1.

## Snapshot tăng dần và theo dõi tệp

Chạy trong một bản sao dự án riêng và chờ bước đầu tiên xuất hiện rồi mới sửa tệp ở cửa sổ khác.

```sh
ghost watch --poll-ms 1000 --verify-every 30 --max-checkpoints 32
```

Mặc định, `--backend auto` dùng FSEvents trên macOS, inotify trên Linux và ReadDirectoryChangesW trên Windows. Nếu hệ điều hành không cung cấp được sự kiện, GhostOS chuyển sang quét định kỳ. Chọn `--backend native` để bắt buộc dùng sự kiện hệ điều hành hoặc `--backend poll` để chỉ quét định kỳ.

GhostOS gom các sự kiện trong 40 ms và xác minh bằng SHA-256 trước khi lưu thay đổi. Khi không có sự kiện, chế độ native chỉ quét đầy đủ sau mỗi 30 vòng. Nhấn Ctrl+C để dừng. Mặc định lệnh tự dừng sau 32 checkpoint hoặc 3.600 vòng.

Sau lỗi ghi, dùng `ghost status` để xem nhật ký mà không kích hoạt khôi phục. Nếu có tiến trình đang ghi, hãy chờ nó hoàn thành. Nếu không còn tiến trình ghi, sao lưu cả dự án và `.ghostos`. Với `pending=checkpoint`, lần mở tiếp theo có khóa workspace sẽ xác minh bản sao trước khi ghi nhận bước bị ngắt. Nếu kiểm tra nhật ký thất bại, hãy dừng và giữ nguyên dữ liệu. [Chi tiết về lưu trữ](SECURITY.md#ledger-publication).

Nếu rewind bị ngắt, hãy dừng các tiến trình ghi và sao lưu toàn bộ dự án kể cả `.ghostos`. Nếu GhostOS báo còn lần khôi phục dang dở, chỉ chạy lại `ghost rewind STEP` với đúng bước được thông báo sau khi đã kiểm tra bản sao. Lệnh sẽ loại bỏ mọi chỉnh sửa sau bước đó.

Với dự án từ 128 mục trở lên, GhostOS có thể chỉ lưu các tệp mới hoặc đã sửa so với một bản đầy đủ. Bản đầy đủ mới chia chỉ mục thành 256 trang Merkle. Bản tăng dần ghi các tệp thay đổi, tệp đã xóa và mã băm gốc mới. GhostOS vẫn đọc lại toàn bộ bản gốc để xác minh SHA-256. Hãy giữ nguyên cả thư mục `.ghostos`. Hãy sao lưu trước khi nâng cấp vì phiên bản cũ không đọc được định dạng Merkle mới. [Xem số đo trên 10.000 tệp và kiểm thử ngắt nguồn máy ảo](RESULTS.md#merkle-checkpoints-and-vm-power-cuts).

**Dự án có nhiều tệp nhỏ trên macOS hoặc Linux?** Sau khi sao lưu riêng, chạy `ghost checkpoint --pack-base` một lần để gom toàn bộ nội dung vào một tệp. Sau mỗi lần sửa, dùng `ghost checkpoint` như thường lệ. Các bước đủ điều kiện dùng chung bản gốc này cho đến lần tạo bản đầy đủ tiếp theo. CoW vẫn là mặc định khi hệ thống hỗ trợ. Trên [10.000 tệp APFS](RESULTS.md#packed-bases-for-small-files), thời gian trung vị tạo bản tăng dần giảm từ 166,971 xuống 98,938 ms và khôi phục 30 thay đổi từ 229,356 xuống 165,370 ms.

Chỉ dùng cho tệp thông thường tối đa 64 KiB mỗi tệp, tổng tối đa 64 MiB, không có liên kết. Bản đóng gói lưu nội dung và các quyền cơ bản. Mỗi bản được nạp cần tối đa 64 MiB RAM cho nội dung cùng bộ nhớ cho chỉ mục. Windows và phiên bản cũ không khôi phục được các bước phụ thuộc vào bản này. [Giới hạn lưu trữ](SECURITY.md#enforcement-and-limits)

Thay đổi xuất hiện rồi biến mất giữa hai lần quét có thể bị bỏ lỡ. Dùng `ghost checkpoint` ngay trước lệnh quan trọng. Dừng các tiến trình đang ghi và xem `ghost diff STEP` trước khi chạy `ghost rewind STEP`.

## Chạy lại đúng kịch bản trong GIF

Cần Python 3, Git, Ollama và mô hình `qwen2.5:7b` đã tải. Chạy `cargo test --workspace --locked` một lần để lưu các thư viện cần thiết. Nếu cổng 11434 đang trống, mở máy chủ trong một Terminal riêng.

```sh
OLLAMA_HOST=127.0.0.1:11434 OLLAMA_NO_CLOUD=1 ollama serve
```

Ở Terminal thứ hai, từ thư mục dự án, chạy lệnh sau.

```sh
python3 scripts/repair-demo.py
```

Chương trình tạo bản sao Git tạm, xác nhận lỗi, kiểm tra đúng đường dẫn và giới hạn mã Rust được phép biên dịch, đối chiếu SHA-256 của kế hoạch rồi chạy Cargo ngoại tuyến. Sau rewind, chương trình kiểm tra Git sạch, HEAD giữ nguyên và lỗi gốc trở lại. Nhấn Ctrl+C trong Terminal máy chủ khi dùng xong.

## Duyệt kế hoạch riêng

```sh
project="$(mktemp -d)"
plan="$(mktemp)"
./ghost run "Tạo tệp demo.md với nội dung KIEM-TRA" --mode plan > "$plan"
digest="$(shasum -a 256 "$plan" | cut -d ' ' -f 1)"
cat "$plan"
```

Sau khi đọc và đồng ý với từng hành động, dùng `./ghost apply "$plan" --sha256 "$digest" --workspace "$project"`. GhostOS từ chối nếu nội dung khác bản đã băm. Hãy giữ tệp kế hoạch ở nơi riêng tư.

- `plan` chỉ in JSON và có thể gọi mô hình cục bộ.
- `guarded` mặc định yêu cầu xác nhận khi ghi đè, xóa, sửa cấu hình có thể thực thi mã, ghi ngoài thư mục, thao tác giao diện hoặc chạy lệnh shell ngoài danh sách. Thiếu terminal tương tác thì hành động cần xác nhận bị từ chối.
- `autonomous` đòi hỏi bản sao CoW mới đã xác minh và có thể xóa tệp thông thường trong dự án. Chỉ dùng trên dữ liệu có thể bỏ đi.

Mặc định mô hình chỉ đề xuất đọc và ghi. Lệnh shell được xác nhận chạy với quyền của tài khoản của bạn. Dữ liệu trong `.ghostos/` có thể chứa mã nguồn và bí mật. Hãy giữ kín cả kế hoạch, bản sao và log.

## Kiểm tra nhanh

| Lệnh | Tác dụng |
| --- | --- |
| `./scripts/check.sh` | Kiểm tra bản phát hành, định dạng, Clippy, test, demo và benchmark nhỏ |
| `./ghost log --workspace "$project"` | Xem số thứ tự, thời gian và thay đổi từng bước |
| `./AX-Check.command` | Thử ô nhập và nút trong cửa sổ AppKit riêng, không cần cấp thêm quyền |
| `GHOST_DEADLINE=60 ./scripts/once.py demo` | Chạy một lần rồi thoát, mã 124 nếu quá hạn |
| `python3 benches/repo.py` | Đo 5 vòng trên 5.000 tệp cục bộ |

Trên máy Apple M5 Pro đã thử, với 61.967.560 byte dữ liệu, trung vị lưu mới là 646 ms và khôi phục 30 thay đổi là 339 ms. Xem [số đo và giới hạn](docs/performance.md). GhostOS được phát hành theo [giấy phép MIT](LICENSE). Các thư viện bên thứ ba và mô hình giữ giấy phép riêng. Xem [các bản phát hành](https://github.com/nhanlt2007/GhostOS/releases).
