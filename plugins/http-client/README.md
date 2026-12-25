# http-client

右側欄分頁，列出資料夾裡 `.http`／`.rest` 檔的請求（VS Code REST Client 的寫法）。**只有點某個請求列才會送出**；列清單、重讀、切環境都不送。

- `###` 分開請求，`@名稱 = 值` 是檔案的變數，`{{名稱}}` 代換。
- 環境：`.vscode/settings.json` 的 `rest-client.environmentVariables`，或 `http-client.env.json`、`http-client.private.env.json`。
- 不跟轉址、串流斷了不重連、自簽憑證不信任。

## HTTP

```http
### 一般請求
POST https://example.com/users
Content-Type: application/json

{ "name": "a" }

### SSE：`text/event-stream` 與 NDJSON 一則一則顯示，可以按「停止」
GET https://example.com/events
Accept: text/event-stream
```

回應依內容排版：JSON、XML、表單、MessagePack、CBOR、Protobuf、影像（只說種類與大小）、其他二進位顯示 hex。`gzip`、`deflate`、`br`、`zstd` 會解開。

## GraphQL

查詢、空一行、變數（可省略）。方法寫 `GRAPHQL`，或加 `X-REQUEST-TYPE: GraphQL` 標頭。網址是 `ws://`／`wss://` 時用 `graphql-transport-ws` 訂閱。

```http
GRAPHQL https://example.com/graphql

query User($id: ID!) { user(id: $id) { name } }

{ "id": "1" }
```

## 二進位與壓縮的請求內容

```http
### `Content-Type` 是 msgpack 或 cbor：內容寫 JSON，送出前編碼
POST https://example.com/pack
Content-Type: application/msgpack

{ "a": 1 }

### `Content-Encoding: gzip`、`deflate` 會壓好再送
POST https://example.com/upload
Content-Encoding: gzip

hello

### 直接寫位元組（`hex` 或 `base64`）
# @body hex
POST https://example.com/raw

0a ff 10
```

## WebSocket 與 TCP

連上後分頁下方出現輸入框，Enter 送一則；「停止」斷線。一個資料夾同時只開一條。

```http
### 連上後依序送出；多則用 `===` 分開
WEBSOCKET wss://example.com/chat

{ "join": "room" }
===
hello

### 一行一行送；`# @crlf` 用 CRLF 結尾
# @crlf
TCP 127.0.0.1:6379

PING

### 包在 TLS 裡的 TCP
TLS example.com:443
```

## 限制

一般請求 30 秒逾時；串流與連線最多 10 分鐘；TCP 30 秒沒有往來就關掉。只顯示回應的開頭，串流只留最新的訊息。不支援：從檔案讀內容（`< 路徑`）、回應處理腳本、`{{$guid}}` 之類的動態變數、OAuth、AWS／Digest 簽章、`Content-Encoding: br`／`zstd` 的請求內容。
