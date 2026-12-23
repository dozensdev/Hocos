# Tool Reference

Generated from `hocos list --json`. Total tools: **264**.

Run `hocos info <tool>` for full JSON schema, parameter types, defaults, and examples.
For minimal LLM token usage, use `hocos list --brief`, `hocos --compact call ...`, or `hocos mcp --compact`.

## ai (4)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `batch` | read | Run many independent tool calls together (optionally in parallel) |
| `chain` | read | Run several tools in sequence, feeding results into later steps |
| `plan` | read | Preview and validate a multi-step workflow before running it |
| `route` | read | Pick the tool that best matches a natural-language task |

## archive (10)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `archive.merge` | read, write | Merge split archive chunks and verify SHA-256 manifest |
| `archive.sevenzip` | read, write, execute | Create, list or extract 7z archives via the external 7z binary |
| `archive.split` | read, write | Split an archive/file into numbered chunks with SHA-256 manifest |
| `archive.tar_create` | read, write | Create a TAR (or TAR+GZIP) archive from files or a directory |
| `archive.tar_extract` | read, write | Extract a TAR or TAR+GZIP archive with safety limits |
| `archive.tar_list` | read | List the contents of a TAR or TAR+GZIP archive |
| `archive.zip_create` | read, write | Create a ZIP / ZIP64 archive (with optional AES-256 or ZipCrypto encryption) |
| `archive.zip_extract` | read, write | Extract a ZIP / ZIP64 archive (supports AES-256 & ZipCrypto passwords) |
| `archive.zip_list` | read | List contents of a ZIP / ZIP64 archive (including encryption & comment) |
| `archive.zip_test` | read | Test a ZIP / ZIP64 archive: verify decompression, MAC/CRC and password |

## audio (10)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `audio.channels` | read | Convert channel count (e.g. stereo to mono) |
| `audio.convert` | read, write | Convert audio format (native WAV bit-depth; mp3/flac/ogg via optional ffmpeg) |
| `audio.info` | read | Inspect WAV, MP3 (ID3 + frame), or FLAC metadata natively |
| `audio.merge` | read | Concatenate multiple WAV or MP3 (lossless frame-boundary) files |
| `audio.normalize` | read | Peak-normalize a WAV file |
| `audio.resample` | read | Change the sample rate of a WAV file |
| `audio.split` | read | Split a WAV file into fixed-duration segments |
| `audio.trim` | read | Trim a WAV or MP3 (lossless frame-boundary) between start_ms and end_ms |
| `audio.waveform` | read | Compute min/max waveform envelope points from a WAV |
| `media.backends` | read | Report native media capabilities and installed external backends (ffmpeg/ffprobe/sqlite3/7z/curl) |

## code (3)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `code.format` | read | Format JSON, XML, HTML, SQL or CSS |
| `code.minify` | read | Minify JSON, XML, HTML or CSS |
| `code.outline` | read | Extract imports, types, and function signatures without bodies |

## compress (4)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `compress.deflate` | read | Raw DEFLATE compress or decompress (RFC 1951) |
| `compress.gzip` | read | Gzip compress or decompress |
| `compress.lz4` | read | Fast pure-Rust LZ4 block compress or decompress (LZ4B framed) |
| `compress.zlib` | read | zlib compress or decompress |

## core (3)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `tool.info` | read | Show the full schema, parameters and examples for one tool |
| `tool.list` | read | List available tools, optionally filtered by category or search text |
| `tool.search` | read | Search tools by describing what you want to do |

## crypto (12)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `crypto.decrypt` | read | Decrypt AE25 AES-256 encrypted text or files with password |
| `crypto.encrypt` | read | Encrypt text or files with password (AES-256-CTR + PBKDF2 + HMAC-SHA1-80) |
| `crypto.hmac` | read | HMAC-SHA256 signature of text |
| `crypto.nanoid` | read | Generate compact URL-safe NanoID(s) |
| `crypto.password` | read | Generate a strong random password |
| `crypto.random` | read | Generate secure random bytes |
| `crypto.totp` | read | Generate or verify an RFC 6238 TOTP 2FA code from a Base32 secret |
| `crypto.ulid` | read | Generate sortable 26-char Crockford Base32 ULID(s) |
| `crypto.uuid` | read | Generate UUIDs (v4 random or v7 time-ordered) |
| `crypto.uuid_parse` | read | Inspect a UUID (version, variant, v7 timestamp) |
| `jwt.decode` | read | Decode a JWT header, payload, and expiration status (no signature check) |
| `jwt.verify` | read | Verify an HS256 JWT signature and expiration |

## data (22)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `data.aggregate` | read | Aggregate metrics (count, sum, avg, min, max, count_distinct) overall or by group |
| `data.convert_types` | read | Convert column types (number, integer, string, boolean, json) |
| `data.css` | read | Query HTML with CSS selectors (tag, .class, #id, [attr], descendant, >) |
| `data.dedupe` | read | Remove duplicate rows (by all fields or selected fields) |
| `data.diff` | read | Compare two datasets (added, removed, changed rows) |
| `data.filter` | read | Filter rows by conditions |
| `data.group` | read | Group rows by fields |
| `data.join` | read | Join two row sets on a key field |
| `data.jsonpath` | read | Query JSON with JSONPath ($.a.b, [*], [n], ..key, filters) |
| `data.merge` | read | Concatenate multiple row arrays into one dataset |
| `data.pipeline` | read | Apply a pipeline of row operations (filter, select, rename, map, dedupe, sort, limit, aggregate, unwrap) |
| `data.query` | read | Run a SQL SELECT query over JSON or CSV rows |
| `data.rename` | read | Rename columns |
| `data.select` | read | Keep only selected columns |
| `data.sort` | read | Sort rows by one or more fields |
| `data.split` | read | Split a dataset into chunks of N rows |
| `data.stats` | read | Descriptive statistics (count, sum, mean, median, mode, min, max, variance, stddev, quartiles) |
| `data.summary` | read | Summarize a dataset: column types, nulls, distinct counts, ranges and samples |
| `data.to_toon` | read | Encode uniform JSON arrays as compact TOON tabular notation |
| `data.transform` | read | Transform column values (upper, lower, trim, replace, arithmetic, round, types, default) |
| `data.validate_schema` | read | Validate rows against a simple schema |
| `data.xpath` | read | Query XML with an XPath subset (/a/b, //tag, @attr, text(), [n], [@attr='v']) |

## date (6)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `cron.parse` | read | Parse a 5-field cron expression and compute next N UTC fire times |
| `date.add` | read | Add or subtract years, months, weeks, days, hours, minutes, seconds |
| `date.diff` | read | Difference between two dates |
| `date.format` | read | Format a date string with tokens (YYYY, MM, DD, HH, mm, ss, ddd, MMM, Z, X) |
| `date.now` | read | Current date and time in a timezone |
| `date.timezone` | read | Convert a date/time to another timezone offset |

## db (8)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `db.backup` | read, write, execute | Create a consistent SQLite database backup (via sqlite3) |
| `db.diff` | read, execute | Compare schemas of two SQLite databases (via sqlite3) |
| `db.export` | read | Export a SQLite table to CSV or JSON (native reader, sqlite3 fallback) |
| `db.import_csv` | read, write, execute | Import a CSV file into a SQLite table (via sqlite3) |
| `db.info` | read | Inspect SQLite database size, pages and table names (native reader, sqlite3 fallback) |
| `db.query` | read, execute | Query a SQLite database (read-only by default, via sqlite3) |
| `db.schema` | read | Extract SQLite schema DDL (native reader, sqlite3 fallback) |
| `db.tables` | read | List tables and views in a SQLite database (native reader, sqlite3 fallback) |

## docs (25)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `docx.create` | read | Create a minimal DOCX from markdown-like text or blocks |
| `docx.read` | read | Read paragraphs, headings, tables and metadata from a DOCX |
| `docx.replace` | read | Losslessly search and replace text in a DOCX (preserves formatting & media) |
| `docx.to_html` | read | Convert a DOCX document to HTML |
| `docx.to_text` | read | Convert a DOCX document to plain text |
| `pdf.compare` | read | Compare extracted text of two PDFs |
| `pdf.create` | read | Create a simple PDF document from text |
| `pdf.extract_text` | read | Extract text and metadata from a PDF |
| `pdf.info` | read | Read metadata and page count from a PDF |
| `pdf.merge` | read | Merge multiple PDFs into one text PDF |
| `pdf.page_numbers` | read | Add 'Page X of Y' footers to a PDF |
| `pdf.rotate` | read | Rotate PDF pages (lossless incremental /Rotate update when possible) |
| `pdf.search` | read | Search text inside a PDF (case-insensitive) |
| `pdf.split` | read | Split extracted PDF page streams into separate PDFs |
| `pdf.watermark` | read | Add a diagonal text watermark to a PDF |
| `pptx.create` | read | Create a minimal PPTX presentation from slides |
| `pptx.export` | read | Export PPTX slide content as Markdown, plain text or JSON |
| `pptx.read` | read | Read slides and text from a PPTX presentation |
| `xlsx.create` | read | Create an XLSX workbook from rows or named sheets |
| `xlsx.export_csv` | read | Export an XLSX worksheet to CSV |
| `xlsx.export_json` | read | Export an XLSX worksheet to JSON records |
| `xlsx.filter` | read | Filter rows in an XLSX worksheet |
| `xlsx.read` | read | Read worksheets and cell values from an XLSX workbook |
| `xlsx.sort` | read | Sort rows in an XLSX worksheet by a column |
| `xlsx.stats` | read | Calculate basic numeric statistics per column in an XLSX sheet |

## encode (5)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `encode.base64` | read | Base64 encode or decode (standard or URL-safe) |
| `encode.hex` | read | Hex encode or decode |
| `encode.html` | read | HTML entity encode or decode |
| `encode.unicode` | read | Unicode escape or unescape (\uXXXX, \u{...}, \xXX) |
| `encode.url` | read | URL percent-encoding, form encoding and decoding |

## files (25)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `files.convert_encoding` | read | Convert a text file between UTF-8, Latin-1, Windows-1252, UTF-16 and ASCII |
| `files.copy` | read, write | Copy a file or directory |
| `files.create` | write | Create a new file, failing if it already exists |
| `files.delete` | destructive | Delete a file or directory (recursive optional; requires confirmation) |
| `files.diff` | read | Diff two text files (unified diff + statistics) |
| `files.duplicates` | read | Find duplicate files by size and SHA-256 |
| `files.empty` | read | Find empty files and empty directories |
| `files.find` | read | Find files and directories by glob pattern |
| `files.grep` | read | Search file contents with regex or plain text |
| `files.hash` | read | Hash a file (md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64) |
| `files.merge` | read, write | Concatenate files into one output file |
| `files.mkdir` | write | Create a directory |
| `files.move` | read, write | Move a file or directory |
| `files.read` | read | Read a text file with optional line range |
| `files.rename` | write | Rename a file or directory within its parent directory |
| `files.rename_batch` | destructive | Rename files in a directory using a regex substitution (dry-run by default) |
| `files.replace` | destructive | Search and replace across files (regex or literal; dry-run by default) |
| `files.size` | read | Calculate file or directory sizes |
| `files.split` | read, write | Split a file into parts by byte size, line count, or number of parts |
| `files.stat` | read | Get file metadata (size, timestamps, kind, permissions) |
| `files.temp` | read, write | Create, list or clean up safe temporary files |
| `files.tree` | read | Show a directory tree as JSON and rendered text |
| `files.type` | read | Detect the type of a file or input (magic bytes + extension + content sniffing) |
| `files.watch` | read | Watch a path for filesystem changes (polling, bounded by duration_ms) |
| `files.write` | read, write | Write text to a file (create or overwrite; append optional) |

## formats (5)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `formats.batch` | read, write | Convert many inputs in one call |
| `formats.compare` | read | Compare two files, structurally for data formats or as text otherwise |
| `formats.convert` | read | Convert data between formats (JSON, YAML, TOML, XML, CSV, INI, JSONL, Markdown, HTML, PDF, DOCX, XLSX, PPTX, PNG, BMP, PPM and more) |
| `formats.detect` | read | Detect the format of a file or data |
| `formats.validate` | read | Validate input against a format (JSON, YAML, TOML, XML, CSV, INI, images, PDF, Office, ZIP) |

## git (3)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `git.diff_parse` | read | Parse a unified diff into files, hunks and changed lines |
| `git.log` | read | Parse `git log` text output into structured JSON commits |
| `git.patch_apply` | read | Apply a unified diff to text |

## hash (2)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `hash.file` | read | Hash a file (md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64) |
| `hash.text` | read | Hash text (md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64) |

## image (22)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `color.convert` | read | Convert colors (#HEX/named) to RGB/HSL/luminance + optional WCAG contrast ratio |
| `image.ascii` | read | Render an image as ASCII art |
| `image.border` | read | Add a solid border around an image |
| `image.compare` | read | Compare two images (pixel diff, similarity, perceptual hash distance) |
| `image.contact_sheet` | read | Compose a contact sheet (grid of thumbnails) from multiple images |
| `image.convert` | read | Convert between PNG, BMP and PPM |
| `image.crop` | read | Crop a rectangle from an image |
| `image.duplicates` | read | Find duplicate or near-duplicate images in a directory (dHash + dimensions) |
| `image.exif` | read | Extract EXIF metadata from a JPEG (camera, exposure, GPS) |
| `image.flip` | read | Flip an image horizontally, vertically or both |
| `image.gif_create` | read | Stitch PNG/BMP/PPM frames into an animated GIF89a (pure Rust) |
| `image.hash` | read | Hash an image (dHash perceptual hash or SHA-256) |
| `image.info` | read | Get image dimensions, format and alpha information |
| `image.optimize` | read | Re-encode an image losslessly (PNG/BMP/PPM), stripping metadata |
| `image.palette` | read | Extract the dominant colors of an image |
| `image.qr` | read | Generate a QR code as PNG, SVG, or ASCII (pure Rust, EC-M, up to 106 bytes) |
| `image.resize` | read | Resize an image (bilinear or nearest) |
| `image.rotate` | read | Rotate an image by 90/180/270 degrees |
| `image.strip_metadata` | read | Losslessly strip EXIF/XMP/comment metadata from JPEG or PNG |
| `image.svg_to_png` | read | Rasterize a basic SVG (rect/circle/ellipse/line/poly) to PNG |
| `image.thumbnail` | read | Generate a thumbnail that fits inside max dimensions |
| `image.watermark` | read | Add a text or image watermark |

## json (4)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `json.diff` | read | Structurally diff two JSON documents |
| `json.format` | read | Format or pretty-print JSON with optional key sorting |
| `json.minify` | read | Minify JSON (remove all insignificant whitespace) |
| `json.validate` | read | Validate JSON syntax |

## math (4)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `math.eval` | read | Evaluate a mathematical expression with optional variables |
| `math.matrix` | read | Matrix ops: add, sub, mul, scale, transpose, trace, det |
| `math.stats` | read | Compute descriptive statistics on a numeric array |
| `unit.convert` | read | Convert units: length, mass, bytes (KB/KiB/MB/MiB), temp, time, speed, area, volume, pressure |

## net (12)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `net.cidr` | read | Inspect IPv4 CIDR subnet range, host count, and IP membership |
| `net.dns` | network | Resolve a hostname to IP addresses |
| `net.download` | write, network | Download a URL to a file |
| `net.email_validate` | read | Validate an email address (syntax) |
| `net.http` | network | Perform an HTTP(S) request (GET, POST, PUT, PATCH, DELETE, HEAD) |
| `net.ip` | read | Inspect an IP address and optionally test membership in a CIDR block |
| `net.links` | network | Fetch a web page and extract links (absolute URLs resolved) |
| `net.meta` | network | Fetch a web page and extract metadata (title, description, OpenGraph, canonical) |
| `net.robots` | network | Fetch and parse robots.txt and check whether a path is allowed for an agent |
| `net.sitemap` | network | Fetch and parse a sitemap.xml (urlset or sitemapindex) |
| `net.status` | network | Check a URL: status code, content type, redirects and response time |
| `net.upload` | read, network | Upload a file via HTTP POST (multipart/form-data) or PUT |

## parse (35)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `parse.bash` | read | Parse shell commands, pipelines, env vars and redirects |
| `parse.code` | read | Tokenize source code (JS/TS, Rust, Python, Go, Java, C/C++, Bash, CSS, JSON) |
| `parse.cookies` | read | Parse a Cookie header into name/value pairs |
| `parse.css` | read | Parse CSS into rules and declarations |
| `parse.csv` | read | Parse CSV into rows (objects with header, or arrays) |
| `parse.datetime` | read | Parse a date/time string (ISO-8601, RFC 2822, Unix timestamp) into structured fields |
| `parse.email` | read | Parse an email message (headers, body, attachments) |
| `parse.env` | read | Parse a .env / dotenv file and optionally diff against .env.example |
| `parse.hcl` | read | Parse HCL / Terraform blocks and attributes |
| `parse.headers` | read | Parse HTTP headers into a list and a lowercase map |
| `parse.html` | read | Parse HTML into metadata, links, headings and plain text |
| `parse.ics` | read | Parse iCalendar (.ics) VEVENT entries into JSON |
| `parse.ini` | read | Parse INI/CFG files into a JSON object |
| `parse.ip` | read | Parse an IP address or CIDR block |
| `parse.json` | read | Parse and validate JSON, returning the value and statistics |
| `parse.json5` | read | Parse JSON5 (comments, trailing commas, unquoted keys) |
| `parse.jsonl` | read | Parse JSON Lines / NDJSON into an array |
| `parse.log` | read | Parse log lines into timestamp, level and message |
| `parse.markdown` | read | Parse Markdown into an AST, HTML and plain text |
| `parse.mime` | read | Parse a MIME message into a tree of headers and parts |
| `parse.query` | read | Parse a query string into key/value pairs |
| `parse.regex` | read | Validate a regular expression and describe its groups |
| `parse.robots` | read | Parse a robots.txt file into user-agent groups and sitemaps |
| `parse.rss` | read | Parse RSS 2.0 or Atom feeds |
| `parse.semver` | read | Parse a semantic version (SemVer 2.0.0) |
| `parse.set_cookie` | read | Parse a Set-Cookie header into name, value and attributes |
| `parse.sitemap` | read | Parse a sitemap.xml or sitemap index |
| `parse.sql` | read | Parse a SQL SELECT statement into a structural summary |
| `parse.toml` | read | Parse TOML into a JSON value |
| `parse.tsv` | read | Parse tab-separated values into rows |
| `parse.url` | read | Parse a URL into scheme, host, port, path, query and fragment |
| `parse.user_agent` | read | Parse a User-Agent string into browser, engine, OS and device |
| `parse.vcard` | read | Parse vCard (.vcf) contact cards into JSON |
| `parse.xml` | read | Parse XML into a JSON-friendly tree with attributes and text |
| `parse.yaml` | read | Parse YAML into JSON values |

## regex (3)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `regex.extract` | read | Extract all regex matches with capture groups |
| `regex.replace` | read | Regex replace with capture-group references ($1, ${name}) |
| `regex.test` | read | Test whether a regex matches text and show the first match with groups |

## semver (2)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `semver.bump` | read | Bump a semantic version (major, minor, patch, prerelease, release) |
| `semver.compare` | read | Compare two semantic versions |

## sql (3)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `sql.format` | read | Format a SQL statement |
| `sql.parse` | read | Parse SQL into a structural summary |
| `sql.validate` | read | Validate a SQL SELECT statement |

## text (28)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `logs.condense` | read | Deduplicate and group log lines with dynamic token normalization |
| `text.case` | read | Convert text case (upper, lower, title, sentence, snake, kebab, camel, pascal, constant, toggle) |
| `text.char_count` | read | Count characters, optionally with character frequencies |
| `text.chunk` | read | Split long text into overlapping chunks for embeddings or summaries |
| `text.cleanup` | read | Clean up text: collapse spaces, trim lines, normalize newlines, drop empty lines |
| `text.compare` | read | Compare two texts (similarity, Levenshtein distance) |
| `text.condense` | read | Condense noisy CLI, web, JSON, grep, or lockfile output to save LLM tokens |
| `text.dedupe_lines` | read | Remove duplicate lines (keep first or last) |
| `text.diff` | read | Diff two texts (unified diff, statistics) |
| `text.extract` | read | Extract emails, URLs or IP addresses from text |
| `text.find_replace` | read | Find and replace text (literal or regex, case-insensitive optional) |
| `text.html_entities` | read | Encode or decode HTML entities |
| `text.lorem` | read | Generate lorem ipsum placeholder words, sentences, or paragraphs |
| `text.markdown_cleanup` | read | Tidy Markdown (line endings, trailing whitespace, blank lines) |
| `text.merge` | read | Merge two texts line-wise (union, intersection, concatenation) |
| `text.normalize` | read | Practical text normalization (zero-width cleanup, full-width -> ASCII, accent folding) |
| `text.number_lines` | read | Prefix each line with a number |
| `text.paragraphs` | read | Split text into paragraphs |
| `text.regex` | read | Regex match, extract, replace or split |
| `text.sentences` | read | Split text into sentences |
| `text.slug` | read | Generate a URL-friendly slug from text |
| `text.sort_lines` | read | Sort lines (alphabetical or numeric, unique, reverse) |
| `text.stats` | read | Text statistics: words, characters, lines, sentences, paragraphs, reading time |
| `text.template` | read | Render a template with {{variables}}, {{#if}}, {{#each}} and filters |
| `text.truncate` | read | Truncate text to a maximum number of characters (word-aware) |
| `text.whitespace` | read | Whitespace operations: normalize, trim lines, tabs to spaces, remove all |
| `text.word_count` | read | Count words, unique words and reading time |
| `text.wrap` | read | Wrap text to a maximum line width |

## video (4)

| Tool | Permissions | Summary |
| --- | --- | --- |
| `video.convert` | read, write, execute | Convert, trim or resize video (via optional ffmpeg backend) |
| `video.extract_audio` | read | Losslessly extract audio track from an MP4/MOV into a playable .m4a (pure Rust, no ffmpeg) |
| `video.info` | read | Inspect video metadata (native MP4/MOV header, or full ffprobe with --allow-exec) |
| `video.trim` | read | Losslessly trim an MP4/MOV clip on keyframe boundaries into a playable .mp4 (pure Rust, no ffmpeg) |
