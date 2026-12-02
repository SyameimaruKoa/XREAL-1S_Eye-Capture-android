# AGENTS.md 掲載用・XREAL 1S Eye Capture 完成形仕様

## 0. 運用ルール

- 必要な情報のみ簡潔かつ明確に記述する。不要な注意書き、当たり前の事実、既知情報の繰り返し、冗長表現、過度な断り書きは禁止する。情報追加は必要性と実用価値が明確な場合に限る。
- 答えに情報が足りないときは推測で埋めず、追加情報の提示を求める。
- 調査は想像や一般論ではなく、実際の資料で行う。Web 情報収集は積極的に行い、公式一次資料を優先する。
- 過去の試行錯誤・意味不明な挙動は無視し、最終的に何をしたいかを正確に把握する。現在進行中の作業にとらわれず、矛盾点を全体から洗い出す。
- git リポジトリでは必ずブランチを切り、命名は `端末名_日付` とする。
- ユーザーが明確に指定する場合を除き、コードの「省略」「削除」「不必要な改変」を禁ずる。
- コマンド実行時は日本語が文字化けしていないか確認する。
- インデントは必ずスペース4つとする。
- Docker は `docker run` ではなく `docker compose` を使う。
- Python で pip 等の追加パッケージを使う場合は必ず仮想環境を使う。
- スクリプト作成時: シェルは `show_help()` で `-h` / `--help` と引数なし時にヘルプを表示し UTF-8 で保存する。PowerShell は `Get-Help` のコメントベース＋`#region` で実装し UTF-8 BOM で保存する。バッチは先頭で shift-JIS を使い、引数なしヘルプはユーザー入力があるまで消えないようにする。Docker 内に組み込む等、人間が直接実行しないものはヘルプ実装不要とする。引数なしで実行できない場合も同じヘルプを表示する。
- 検証デバイスはSC-52Bを使用する。
  - 接続方法: sc-52b.bass-uaru.ts.net
  - 接続プロトコル: SSH.ADB
  - 画面ロック解除関係: lockctlを使用。PINは0000
  - 画面操作: 基本はADB-MCPを使用し、ADB-MCPの範囲外、ADB-MCPで操作不能な場合のみ、SSを撮り状況把握、操作を許可する

## 1. 最優先目標

**RAW 以外で保存するファイルは、ISO BMFF（ISO/IEC 14496-12）に完全に沿った、特殊性のない普通のファイルでなければならない。** 独自 box、不正なサンプルテーブル、空の `moov`、後付けで不整合になったトラックは一切禁止する。

**Google フォト等、柔軟性の効かないプレーヤーで正しく再生できることが最優先である。** 利便性・クラッシュ耐性はその上での secondary goal とする。

目的: XREAL 1S の映像・音声・IMU を Android 端末1台で撮り、標準準拠ファイルを1回だけ書き込んで残す。

## 2. 「1回書き込み」の定義

- **1回**: 最終ファイルを1つ生成し、そこへ追記し続けること。停止時の `moov` 追記も同じストリームの継続であるため1回である。
- **2回（禁止）**: `Android/data` へ staging してから DCIM へコピー、sidecar から全体を作り直す、別ファイルへ書き出す行為。
- **唯一の例外**: 「RAW → 標準 MP4」モードのみ2回を許容する。

## 3. 入力と対応モード

| 系統 | 経路 | 形式 |
|---|---|---|
| 映像 | USB Ethernet TCP `169.254.2.1:52995` | HEVC Annex B バイトストリーム（再エンコード禁止） |
| 映像 | USB UVC Bulk | HEVC `2048×1512` パススルー（再エンコード禁止） |
| 音声 | USB オーディオ（XREAL マイク優先） | 48 kHz / モノラル AAC-LC |
| IMU | `169.254.2.1:52998` | ジャイロ＋加速度、約 1000 Hz |

対応モードは `720p/30` `1600p/30` `1600p/60` `UVC HEVC` の4つである。`720p60`・`1920x1080`・`2560x1440` はファームウェア側で拒否されるため仕様外とする。クロップ・画角加工・レンズプロファイルは書かない（Gyroflow は NoDistortion）。

## 4. 保存モード

| モード | 書き込み | 挙動 | 位置づけ |
|---|---|---|---|
| **直接 MP4（デフォルト）** | 1回 | DCIM の最終ファイルへ video/audio/メタデータトラックを追記。停止時に末尾へ `moov` を書いて非フラグメント MP4 として確定。コピーも再 mux もしない | Google フォト再生最優先＋Gyroflow 無パッチ補正。利便性が高い |
| **fMP4** | 1回 | 先頭 `moov` + `moof`/`mdat` 追記。gyrf サンプルも逐次。`IS_PENDING` は先頭 moov 後に解除 | kill されても途中まで読める。**標準準拠と Google フォト再生を満たして初めて残る**。満たさない場合は仕様外 |
| **RAW → 標準 MP4** | 2回（唯一の例外） | 撮影中は HEVC/AAC/GCSV サイドカー、停止時に標準 MP4 を生成 | 端末内で事後変換 |
| **RAW のみ** | 1回 | 生データだけ保存。MP4 は作らない | **究極の安全策**。PC で復旧する |

直接 MP4 は停止前に `moov` が無いため kill すると読めない。fMP4 を残すのはそのためである。UI の選択順は直接 MP4 を先頭にする。

## 5. 出力ファイルとトラック構成

- MP4 / `.json` / `.gcsv` はすべて **`DCIM/100XREAL/VID_yyyyMMdd_HHmmss.*`** とする。
- MP4 は `MediaStore.Video` に登録する。`.json` / `.gcsv` は **`MediaStore.Files` が DCIM を拒否する制約**があるため、SAF で `DCIM/100XREAL` のツリーを1回だけ許可してもらい、そこへ兄弟ファイルとして書く。
- トラック構成:
  - `video`: HEVC、SampleEntry = **`hvc1`**、`hvcC` に VPS/SPS/PPS を格納
  - `audio`: AAC-LC 48 kHz / mono、SampleEntry = **`mp4a`**、`esds` box 内の `DecoderSpecificInfo` = **AudioSpecificConfig (ASC)**
  - `metadata`: Sample Description Box (`stsd`) の SampleEntry = **`gpmd`**、payload = **Gyroflow Protobuf**。Gyroflow 公式ドキュメントはこのトラックを `hdlr='meta' / stsd='gyrf'` と表記するが、FFmpeg の MOV muxer が書けるのは `gpmd` のみ（`movenc.c` に `gyrf` は無い）。Gyroflow の detect は SampleEntry 名ではなく magic string `GyroflowProtobuf` で行うため、`gpmd` で正しく動く。
- FFmpeg は `AV_CODEC_ID_BIN_DATA` を既定で `gpmd` にマップする。`codec_tag` は 0 のまま自動解決に任せ、`gyrf` を強制しない。handler_name は `XREAL IMU` にして GoPro 誤検出を避ける。
- `gyrf` トラックの各サンプルは **Gyroflow Protobuf の `Main` メッセージ**である。`magic_string` は **`GyroflowProtobuf`**。先頭サンプルは `Header` + `FrameMetadata`、以降のサンプルは `FrameMetadata` のみとする。映像1フレームにメタデータ1サンプル（1:1）を保つ。detect は magic string で行い、handler name は GoPro 誤検出を避ける任意文字列にする。
- サンプルテーブル `stts` / `stsc` / `stsz` / `stco`（必要なら `co64`）は完全に揃える。`empty_moov` は禁止する。直接 MP4 の `moov` は末尾でよい（標準的な配置）。先頭へ置く `faststart` は second pass になるため**1回書き込みに反する**。
- `.json` は撮影情報（解像度・fps・時刻・デバイス情報）、`.gcsv` は **GCSV（Gyroflow CSV / gyro csv）形式の IMU バックアップ**である。`GYROFLOW IMU LOG` / `version,1.3` / `tscale` `gscale` `ascale` / `t,gx,gy,gz,ax,ay,az`。Gyroflow は MP4 単体で動くが、同名 `.gcsv` サイドカーも読める。

## 6. タイムライン

3ストリームを単一の `1/1_000_000` timebase に載せる。

- video PTS: カメラ時刻を先頭フレーム着信時刻にアンカー（UVC は着信時刻）、単調・最小1 µs進める。
- audio PTS: 開始時刻 + `framesWritten × 1024 / 48000`。
- gyrf サンプル PTS: 対応する video フレームの PTS。duration は実 PTS 差分から作る。
- 固定 `16,666 µs` と `getFrameRate()` の30/60決め打ちを廃止し、**実 fps を `Header`/mux/gyrf 生成の3箇所へ同じ値で渡す**。
- AAC の Android 互換性は sidecar remux ではなく JNI muxer 側の `esds`/ASC 設定で解決する。

## 7. 音声・IMU の実装要件

- 2ch で受けて左 ch のみ AAC-LC 化する。MediaCodec 出力を stream-copy し、再エンコードはしない。
- ASC は実値を使う（`{0x11,0x88}` 決め打ち禁止）。
- diagnostics が ON でも AAC を muxer へ渡し、MP4 音声が消えないようにする。
- 波形は本体・外部 Presentation・放置画面の3か所に表示する。10秒連続完全ゼロで診断警告を出す（録画は止めない）。
- Gyroflow Protobuf の `IMUData` は **`sample_timestamp_us`（µs）**、**`gyroscope_x/y/z`（deg/s）**、**`accelerometer_x/y/z`（m/s²）** である。GCSV の `gscale` は rad/s、`ascale` は g であるため、protobuf 化では角速度を **×180/π**、加速度を **×9.80665** して書き込む。タイムスタンプは撮影開始0基準とする。
- IMU は切断後も再接続ループで継続する。

## 8. PC 側 RAW 復旧ツール

RAW のみは究極の安全策であるため、PC で MP4 にまとめる手段を必ず用意する。

- `scripts/mux_raw_on_pc.sh` / `scripts/mux_raw_on_pc.ps1`
- 入力: `adb pull` した `xreal_yyyyMMdd_HHmmss.hevc` / `.aac` / `.gcsv` / `.json`
- 処理（再エンコードなし）:
  1. HEVC は Annex B のまま、AAC は必要なら **ADTS** ヘッダを付与
  2. `ffmpeg -f hevc -f aac -c copy` で標準 MP4 を生成
  3. GCSV を rad/s → deg/s、g → m/s²、0基準で **Gyroflow Protobuf `Main`** フレーム化
  4. **`gyroflow_proto_inject`** で `stsd='gyrf'` のメタデータトラックを注入。公式ツールは audio を運ばないため、ffmpeg の stream-copy で audio を別途残す
  5. `VID_yyyyMMdd_HHmmss.mp4` を出力
- 解像度・fps は `.json` から判定する（`1280,720,30` 決め打ち禁止）。
- 検証は **`gyro2bb --dump`** で `Detected camera: XREAL 1S` を確認する。
- テキスト形式は `.jsonl`（1行1 `Main`）も扱えるようにする。
- ヘルプは §0 の AGENTS.md ルールに従う。`.sh` は `show_help()` で `-h/--help` と引数なしに表示（UTF-8）。`.ps1` は `Get-Help` コメントベース＋`#region`（UTF-8 BOM）。
- README に復旧手順を明記する。

## 9. 操作

- 録画ボタン1タップで開始する。USB 権限ダイアログ・UVC 有効化後に自動再開し、二度押しを不要とする。
- 切断時は現在のファイルを確定 → 再接続 → 新規ファイルを自動開始する（1セッション1ファイル、PTS は繋がない）。
- 保存中にアプリを閉じようとしたら警告を出す。
- **`HeadlessReceiver` は開発用デバッグフック**であり製品仕様外とする。

## 10. ビルド

- Gradle 不使用。JDK 21、`build-tools/35.0.0`、`platforms/android-35`。
- `minSdk 30` / `targetSdk 35` / `arm64-v8a`。
- Rust ソースをリポジトリで管理し、`.so` はビルド成果物として `lib/arm64-v8a/` へ同梱する。
- Linux の `build.sh` と Windows の `build.ps1` で同一 APK ができること（現状 `build.sh` は Material classpath 欠落・minSdk 31 で壊れているため直す）。両スクリプトとも §0 のヘルプルールを満たす。
- CI は `*Gen.java` もコンパイル対象にする。
- 作業開始時に §0 のブランチ命名ルールでブランチを切る。

## 11. 受け入れ条件

0. **Google フォトでサムネ・記録時間・等速再生が出ること。全保存モードの出力で最優先。** 他条件はこれに従属する。
0b. `ffprobe` が警告なしに3トラックを読み、ISO BMFF の box 構造に不正が無いこと。
0c. `ffprobe` でメタデータトラックが **`codec_tag_string=gpmd`** で、payload 先頭に magic `GyroflowProtobuf` があることを確認すること。
1. デフォルトは直接 MP4。Gyroflow が無パッチで `Detected camera: XREAL 1S` を返すこと。
2. 直接 MP4・fMP4 とも停止時に sidecar からの再 mux・コピーが走らないこと（同一ファイルへの追記のみ）。
3. 2回書き込みを許すのは RAW → 標準 MP4 のみとすること。
4. 全4画質で3トラック・duration がほぼ一致すること。
5. `gyro2bb --dump` が `Detected camera: XREAL 1S` と IMU サンプルを返すこと。
6. Galaxy / Photos でサムネ・記録時間・等速再生（speed=1.0）が確認できること。
7. fMP4 は `am force-stop` 後も DCIM の MP4 が3トラックで読めること。直接 MP4 は停止完了後に読めること。
8. 30/60 fps で gyrf 尺が映像尺の2倍／半分にならないこと。
9. RAW のみの3ファイルを PC スクリプトに渡すと3トラック MP4 が生成され、解像度・fps・ジャイロ値（deg/s・m/s²）が正しいこと。
10. ソースから APK が再ビルドでき CI が通ること。

## 12. 非目標

再エンコード、表示クロップ、レンズプロファイル捏造、720p60／1080p／WQHD、`Android/data` への staging、非 RAW モードでの停止時 remux、HeadlessReceiver の製品化、gcsv 必須化、`gyrf` の強制（FFmpeg が書けない）、`empty_moov`、`faststart` のための2回目書き込み、**ユーザーが明示しないコードの削除・省略**。

## 13. 出典（AGENTS.md の「実際に調査する」ルールに基づく）

- Gyroflow 公式: [Gyroflow protobuf](https://docs.gyroflow.xyz/app/technical-details/gyroflow-protobuf.md) — `hdlr='meta'` / `stsd='gyrf'` / `Main` / magic `GyroflowProtobuf` / 1:1 サンプル
- Gyroflow 公式: [GCSV Format](https://docs.gyroflow.xyz/app/technical-details/gcsv-format.md) — `gscale`=rad/s / `ascale`=g / `version,1.3`
- Gyroflow 公式: [Parsing Gyro Data](https://docs.gyroflow.xyz/app/technical-details/parsing-gyro-data.md) — GCSV と Gyroflow Protobuf の2形式
- telemetry-parser: [gyroflow.proto](https://github.com/AdrianEddy/telemetry-parser/blob/master/src/gyroflow/gyroflow.proto) / [binary.rs](https://raw.githubusercontent.com/AdrianEddy/telemetry-parser/master/src/gyroflow/binary.rs) — 単位・magic・detect
- GoPro: [gpmf-parser README](https://github.com/gopro/gpmf-parser) — `gpmd` = GPMF
- FFmpeg: [isom.c](https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/libavformat/isom.c) / [movenc.c](https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/libavformat/movenc.c) / [Formats](https://ffmpeg.org/ffmpeg-formats.html#mov-1) — `BIN_DATA→gpmd` 既定、`hvc1`、断片化フラグ
- Android: [MediaStore](https://developer.android.com/reference/android/provider/MediaStore.MediaColumns) — `IS_PENDING` / `RELATIVE_PATH`
