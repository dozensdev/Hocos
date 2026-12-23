# hocos Quick Recipes

## Format Conversion (`formats.convert`)

Supports JSON, YAML, TOML, XML, CSV, INI, JSONL, Markdown, HTML, PDF, DOCX, XLSX, PPTX, PNG, BMP, PPM:

```sh
hocos --compact call formats.convert --arg input_path=data.json --arg output_path=data.yaml
hocos --compact call formats.convert --arg input_path=notes.md --arg output_path=notes.pdf
hocos --compact call formats.convert --arg input_path=book.xlsx --arg output_path=sheet1.csv --arg sheet=0
hocos --compact call formats.convert --arg "input=a,b\n1,2" --arg from=csv --arg to=json
```

## MP4 / Video

```sh
# Pure Rust lossless keyframe trim (no ffmpeg needed)
hocos --compact call video.trim --arg input_path=in.mp4 --arg start_ms=5000 --arg end_ms=15000 --arg output_path=clip.mp4

# Pure Rust lossless MP4 -> M4A audio extract (no ffmpeg needed)
hocos --compact call video.extract_audio --arg input_path=in.mp4 --arg output_path=audio.m4a

# Transcode / resize / WebM / GIF (requires ffmpeg + --allow-exec)
hocos --allow-exec --compact call video.convert --arg input_path=in.mp4 --arg output_path=out.webm --arg start=00:00:05 --arg duration=10 --arg scale=1280:-1 --arg crf=28
```

## PDF

```sh
hocos --compact call pdf.extract_text --arg input_path=doc.pdf --arg output_path=doc.txt
hocos --compact call pdf.create --arg input_path=notes.txt --arg output_path=out.pdf --arg title=Report --arg page_size=a4 --arg watermark=DRAFT --arg page_numbers=true
```

## Images & Audio

Note: `image.*` tools take **`path`**, not `input_path`.

```sh
hocos --compact call image.convert --arg path=pic.png --arg output_path=pic.bmp
hocos --compact call image.qr --arg "input=https://example.com" --arg output_path=qr.png
hocos --compact call audio.convert --arg input_path=in.wav --arg output_path=out.wav --arg bits=16 --arg sample_rate=44100 --arg channels=1
```

## SQL Over JSON / CSV

```sh
hocos --compact --format toon call data.query --arg input_path=rows.json --arg "query=SELECT name, score FROM data WHERE score > 50"
```

## MCP Compact Call (`hocos mcp --compact`)

```json
{
  "method": "tools/call",
  "params": {
    "name": "call",
    "arguments": {
      "tool": "formats.convert",
      "args": { "input_path": "data.json", "output_path": "data.yaml" }
    }
  }
}
```

## Windows PowerShell 5.1 Tip

PowerShell 5.1 strips inner double quotes on native `.exe` args. Pass complex JSON via stdin (`--json -`) or file (`--json @args.json`).
