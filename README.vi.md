<p align="center">
  <img src="design/app-icon.svg" alt="Logo OnTheFly" width="128" height="128">
</p>

<h1 align="center">OnTheFly</h1>

<p align="center">
  Để mô hình AI dùng máy tính thay bạn, bằng giọng nói hoặc chữ.<br>
  Mã nguồn mở, và rất nhẹ: cả ứng dụng chỉ là một bản tải 4,9 MB.
</p>

<p align="center">
  <a href="https://github.com/transybao1393/OnTheFly/releases"><img src="https://img.shields.io/badge/ph%C3%A1t%20h%C3%A0nh-v0.8.0-C1121F" alt="phát hành v0.8.0"></a>
  <a href="https://github.com/transybao1393/OnTheFly/releases"><img src="https://img.shields.io/badge/t%E1%BA%A3i%20v%E1%BB%81-4.9%20MB-success" alt="Dung lượng tải về: 4,9 MB"></a>
  <a href="#giấy-phép"><img src="https://img.shields.io/badge/gi%E1%BA%A5y%20ph%C3%A9p-MIT-blue" alt="Giấy phép: MIT"></a>
  <img src="https://img.shields.io/badge/macOS-12.3%2B%20%C2%B7%20Apple%20Silicon-black?logo=apple" alt="macOS 12.3 trở lên, Apple Silicon">
  <img src="https://img.shields.io/badge/c%C3%B4ng%20ch%E1%BB%A9ng-b%E1%BB%9Fi%20Apple-success" alt="Đã được Apple công chứng">
  <img src="https://img.shields.io/badge/giao%20di%E1%BB%87n-EN%20%C2%B7%20VI%20%C2%B7%20JA-informational" alt="Giao diện tiếng Anh, tiếng Việt và tiếng Nhật">
</p>

<p align="center">
  <a href="README.md">English</a> · <b>Tiếng Việt</b> · <a href="README.ja.md">日本語</a>
</p>

Bạn yêu cầu trong một thanh nhỏ nổi trên màn hình; mô hình nhìn màn hình của bạn rồi dùng chuột và bàn phím để làm việc đó. Bạn chọn mô hình: Claude, các mô hình của OpenAI, hoặc một mô hình chạy ngay trên máy bạn.

## Xem thử

Các đoạn dưới đây quay giao diện thật. Yêu cầu trong đó là mô phỏng, nên không có hình nào là quay một màn hình thật đang được điều khiển.

**Yêu cầu bằng lời bình thường.** Gõ yêu cầu; từng bước OnTheFly làm được liệt kê ngay khi diễn ra.

![Một yêu cầu gõ bằng bàn phím đang được thực hiện, danh sách hoạt động đang mở](docs/media/request.gif)

**Hoặc chỉ cần nói.** Chữ hiện ra khi bạn nói, và một quãng ngừng sẽ gửi yêu cầu đi. Khi đang làm, cũng chính nút đó dừng mọi thứ.

![Nói một yêu cầu, rồi dừng bằng một nút duy nhất](docs/media/voice.gif)

**Hỏi trước khi làm việc không thể hoàn tác.** Bạn thấy điều sắp xảy ra và lý do nó hỏi.

![Thẻ xác nhận trước khi gửi một email](docs/media/confirm.gif)

**Giành lại quyền bất cứ lúc nào.** Chạm vào chuột hoặc bàn phím là nó tạm dừng cho đến khi bạn bảo tiếp tục.

![Thanh tạm dừng khi người dùng giành lại quyền, rồi tiếp tục](docs/media/take-over.gif)

**Con trỏ riêng.** OnTheFly hiện một con trỏ bóng có nhãn cho việc nó làm, nên bạn luôn phân biệt được thao tác của nó với của bạn.

![Con trỏ bóng di chuyển, bấm, kéo và cuộn](docs/media/ghost-pointer.gif)

## Tải về

**macOS (Apple Silicon):** tải `OnTheFly_0.8.0_arm64.dmg` ở [trang Releases](https://github.com/transybao1393/OnTheFly/releases), mở ra rồi kéo OnTheFly vào Applications. Ứng dụng đã được ký và Apple công chứng (notarize). Cần macOS 12.3 trở lên (14 trở lên để chụp màn hình).

**Windows (bản xem trước):** `OnTheFly_0.8.0_x64-setup.exe` có trên cùng trang đó. Bản này được dựng và kiểm thử trên CI nhưng chưa từng chạy trên máy Windows thật, và chưa được ký số nên SmartScreen sẽ cảnh báo.

Lần đầu bạn chọn ngôn ngữ giọng nói, OnTheFly tải mô hình nhận dạng cho ngôn ngữ đó. Ngoài ra không tải gì khác.

## Chọn mô hình

Bạn dùng mô hình của chính mình. Không có gì đi kèm sẵn và không cần tài khoản OnTheFly.

| Kết nối | Bạn cần | Chi phí |
| --- | --- | --- |
| Claude Code | Claude Code đã cài và đã đăng nhập | Theo gói bạn đang có |
| Khóa API của Anthropic | Một khóa từ Anthropic Console | Trả theo mức dùng |
| OpenAI hoặc tương thích | Khóa API của OpenAI, hoặc địa chỉ một máy chủ tương thích như Ollama hay LM Studio | OpenAI: trả theo mức dùng; mô hình trên máy: miễn phí |

Khóa API được giữ trong kho mật khẩu của hệ điều hành, không bao giờ nằm trong tệp cài đặt. Mô hình dùng qua kết nối tương thích OpenAI phải đọc được hình ảnh và gọi được công cụ.

Với Claude Code, bạn có thể nêu tên mô hình trong phần cài đặt. Để trống nếu muốn dùng mô hình mặc định của Claude Code, hoặc nhập `sonnet` hay `haiku` để phản hồi nhanh hơn.

### Dùng OnTheFly từ chương trình AI khác

OnTheFly còn chạy một máy chủ MCP nội bộ (chỉ ở 127.0.0.1, có mã xác thực), nên chương trình có sẵn mô hình riêng có thể dùng công cụ chuột và bàn phím của OnTheFly. Mục Cài đặt → Kết nối cho biết cần sao chép gì cho Claude Code, Codex và Gemini CLI, cùng địa chỉ và tiêu đề xác thực cho các chương trình khác. Ứng dụng ChatGPT không kết nối được theo cách này vì nó chỉ tới được máy chủ trên internet.

## An toàn

Một AI cầm chuột và bàn phím của bạn thì phải có phanh. Những điều sau được bật sẵn:

- **Giành lại quyền bất cứ lúc nào.** Bạn bấm chuột hoặc nhấn phím là nó tạm dừng. Chỉ bạn mới cho chạy tiếp được, từ thanh lệnh. (Ở chế độ dùng con trỏ thật, di chuột cũng làm nó tạm dừng.)
- **Dừng.** Chỉ một nút: khi đang thực hiện yêu cầu, nút micrô trở thành nút dừng. Nhấn Escape hai lần hoặc dùng trình đơn ở khay hệ thống cũng dừng được.
- **Hỏi trước.** Nó hỏi trước khi bấm vào nút có vẻ gây mất dữ liệu, gõ vào ô mật khẩu, dùng phím tắt thoát hay xóa, làm bất cứ gì trong cửa sổ dòng lệnh hoặc phần cài đặt hệ thống, và mở liên kết có mang dữ liệu. Nó cũng hỏi trước khi gõ thông tin thẻ vào một trang không dùng để thanh toán. Một lượt tìm kiếm ngắn trên trang tìm kiếm quen thuộc thì được mở mà không hỏi. Có chế độ chặt hơn: hỏi trước mọi thao tác.
- **Đã từ chối là dừng hẳn.** Khi bạn từ chối, hoặc không trả lời trong một phút, yêu cầu kết thúc tại đó. Không còn thao tác nào được làm thêm, nên mô hình không thể đi đường khác để đạt cùng kết quả.
- **Mỗi lần một thao tác.** Khi lời xác nhận đang hiện, không gì khác chạy được, nên mô hình không thể tự duyệt yêu cầu của chính nó.
- **Ứng dụng bị chặn.** Nêu tên những ứng dụng nó không bao giờ được đụng tới.
- **Mật khẩu** không xuất hiện trong nhật ký, lời xác nhận hay những gì mô hình được thấy.

Các quy tắc này bắt lỗi sơ suất; chúng không phải là một hộp cát cách ly. Một trang web có ý đồ xấu vẫn có thể đánh lừa mô hình theo cách không phép kiểm tra nào thấy được. Hãy quan sát nó làm gì, và dùng chế độ "hỏi trước mọi thao tác" cho việc nhạy cảm.

## Làm được những gì

Mọi thứ chuột và bàn phím làm được: bấm, bấm đúp, bấm phải, nhấn giữ, kéo theo đường đi, cuộn, giữ phím và nút, gõ bằng mọi ngôn ngữ, và nhấn phím tắt đúng theo bố cục bàn phím của bạn. Nó nhắm được cửa sổ phía trước, trình đơn đang mở, thanh trình đơn, Dock hoặc thanh tác vụ, trên mọi màn hình.

- **Con trỏ ma.** OnTheFly hiện con trỏ riêng và nhấn các nút thông thường qua hệ thống trợ năng, nên con trỏ của bạn vẫn ở yên. Khi ứng dụng cần một cú bấm thật, con trỏ của bạn được mượn trong chốc lát rồi trả về chỗ cũ.
- **Đọc được trang.** Trong Chrome, các trình duyệt Chromium khác và ứng dụng Electron như VS Code hay Slack, OnTheFly lấy danh sách nút, liên kết và ô nhập của chính trang đó trong lúc làm việc, nên mô hình thao tác trên các nút có tên thay vì đoán từ ảnh chụp.
- **Nhiều bước một lượt.** Mô hình gửi được cả kế hoạch trong một lần: mở trang, chờ một nút xuất hiện, bấm vào, gõ chữ, và xử lý cả những thứ có thể hiện hoặc không, như bảng hỏi cookie. Ít lượt trao đổi với mô hình hơn nên một yêu cầu xong sớm hơn: khoảng một nửa thời gian trong các lần thử của chúng tôi.
- **Biết mỗi trang dùng để làm gì.** OnTheFly có sẵn bản đồ 60 loại trang web và ứng dụng, và biết khoảng 700 trang web cùng 500 ứng dụng thuộc loại nào: nền tảng video, sàn mua sắm, ngân hàng. Với mỗi loại, nó biết các trang, mỗi trang làm được gì, bước tiếp theo là gì và việc nào cần bạn đồng ý, nên mô hình lên kế hoạch cho cả chặng đường ngay từ đầu thay vì phải dò màn hình. Trang chưa gặp được ghi lại một lần, chỉ trên máy của bạn, và có thể xóa trong phần Cài đặt.
- **Nhớ phím tắt.** Có sẵn một danh mục phím tắt, đọc thêm phím tắt riêng của từng ứng dụng từ trình đơn, và ưu tiên một phím tắt thay cho nhiều lần bấm.
- **Giao diện và lời xác nhận bằng tiếng Anh, tiếng Việt và tiếng Nhật.** Ngôn ngữ hệ thống khác sẽ dùng tiếng Anh.
- **Luôn ở trên cùng.** Thanh lệnh và con trỏ ma nằm trên mọi thứ, kể cả ứng dụng toàn màn hình.
- **Gọn gàng.** Ẩn thanh lệnh vào thanh trình đơn (khay hệ thống trên Windows). Bấm vào biểu tượng để mở nhanh ô nói và gõ; bấm phải để mở trình đơn.

Hệ điều hành không cho bất kỳ ứng dụng nào thuộc loại này điều khiển màn hình đăng nhập hay màn hình khóa, hộp thoại xin quyền quản trị, và một số ô mật khẩu.

## Giọng nói

Việc chuyển giọng nói thành chữ chạy ngay trên máy bạn bằng Whisper (whisper.cpp). Phần giọng nói không gửi những gì bạn nói đi đâu cả.

- **Nghe liên tục.** Bấm micrô một lần; OnTheFly nhận ra khi bạn ngừng nói, thực hiện yêu cầu, và vẫn nghe suốt trong lúc đó. Điều bạn nói khi nó đang làm là yêu cầu tiếp theo và thay cho việc đang làm, nên giọng người khác hay video gần micrô cũng có tác dụng như vậy. Vẫn có phím tắt nhấn-để-nói.
- **Chữ hiện ngay.** Lời bạn nói hiện lên thanh lệnh trong lúc bạn nói.
- **Tên riêng cần biết.** Danh sách tên ứng dụng và trang web có sẵn (và tên của riêng bạn, trong phần cài đặt) giúp nó viết đúng những tên như VnExpress.
- **Micrô của bạn.** Chọn micrô muốn dùng; OnTheFly báo nếu không nghe được gì từ micrô đó.

Lần chạy đầu tiên, bạn chọn ngôn ngữ mình nói, và mô hình phù hợp được tải về kèm thanh tiến trình. Mô hình không bao giờ được đóng gói sẵn trong ứng dụng, và mọi lượt tải đều được kiểm tra mã băm:

| Mô hình | Dung lượng tải | Phù hợp cho |
| --- | --- | --- |
| large-v3-turbo | 574 MB | Mặc định. Chính xác nhất ở mọi ngôn ngữ, kể cả tiếng Việt |
| small | 190 MB | Nhẹ hơn; tạm được với các ngôn ngữ khác |
| base | 60 MB | Trên thực tế chỉ hợp tiếng Anh |
| tiny | 32 MB | Lệnh tiếng Anh ngắn trên máy chậm |

Micrô chỉ mở khi OnTheFly đang nghe (nút micrô chuyển sang màu đỏ), và mô hình được gỡ khỏi bộ nhớ sau năm phút không dùng.

## Nhẹ máy

Không thăm dò định kỳ, không chụp màn hình liên tục, không bộ hẹn giờ chạy nền. Màn hình chỉ được chụp khi mô hình yêu cầu nhìn, và cây trợ năng được ưu tiên hơn ảnh chụp ở những chỗ nó đã đủ.

## Dựng từ mã nguồn

Cần Rust (bản stable), Node 22 trở lên, pnpm và CMake. Trên macOS cần thêm Xcode command line tools; trên Windows cần MSVC build tools và LLVM.

```sh
pnpm install
pnpm tauri dev      # chạy khi phát triển
pnpm tauri build    # tạo bộ cài
cargo test --workspace
```

**macOS được dựng trên máy Mac**, không phải trên CI: `scripts/build-mac.sh` (thêm `--open` để mở kết quả). Đặt `APPLE_SIGNING_IDENTITY` là một chứng chỉ lấy từ `security find-identity -v -p codesigning` để các quyền riêng tư bạn đã cấp còn hiệu lực sau mỗi lần dựng lại; nếu không, ứng dụng được ký tạm và macOS sẽ hỏi lại sau mỗi lần dựng. OnTheFly chạy trên macOS 12.3 trở lên. Bản phát hành không ghi tệp nhật ký nào. Để lần theo lỗi, `scripts/build-mac.sh --trace` tạo bản có ghi nhật ký chẩn đoán (chỉ thời gian và số đếm, không bao giờ có âm thanh, lời nói hay nội dung bạn gõ); `scripts/notarize-mac.sh` từ chối công chứng bản như vậy.

**Windows được kiểm tra trên CI**: quy trình `Windows check` dựng và chạy kiểm thử trên máy Windows. Nó cũng dựng bộ cài Windows và giữ kèm lượt chạy trong 7 ngày. Nó chỉ chạy khi được khởi động bằng tay và tự bỏ qua khi kho mã ở chế độ riêng tư.

Trên macOS, khi được hỏi, hãy cấp cho OnTheFly quyền Ghi màn hình và Trợ năng trong Cài đặt hệ thống → Quyền riêng tư & Bảo mật. Chụp màn hình cần macOS 14 trở lên.

Phím tắt mặc định: `Ctrl+Alt+Space` hiện hoặc ẩn thanh lệnh, giữ `Ctrl+Alt+T` để nói. Cả hai đều đổi được trong phần cài đặt.

## Bố cục mã nguồn

| Đường dẫn | Nội dung |
| --- | --- |
| `crates/onthefly-types` | Hợp đồng chung: các kiểu và trait |
| `crates/onthefly-control` | Lớp an toàn (đường duy nhất để chạm tới hệ điều hành) |
| `crates/onthefly-macos`, `crates/onthefly-windows` | Màn hình, trợ năng và nhập liệu theo từng hệ điều hành |
| `crates/onthefly-agent` | Công cụ, máy chủ MCP nội bộ, và các kết nối Claude Code, Anthropic, tương thích OpenAI |
| `crates/onthefly-voice` | Thu âm, nhận biết quãng ngừng và Whisper |
| `src-tauri` | Vỏ ứng dụng: cửa sổ, khay hệ thống, phím tắt |
| `src` | Giao diện thanh lệnh và cài đặt (TypeScript, không dùng framework) |
| `design` | Bản vẽ gốc của biểu tượng |

Linux sẽ được hỗ trợ sau macOS và Windows.

## Giấy phép

MIT. Xem [LICENSE](LICENSE).
