param(
    [string]$Fixture = 'target/http-test.wav',
    [ValidateRange(1024, 65535)]
    [int]$Port = 8765
)

$ErrorActionPreference = 'Stop'
$file = Get-Item -LiteralPath $Fixture
if ($file.PSIsContainer -or $file.Length -lt 44 -or $file.Length -gt 1MB) {
    throw 'Use a generated WAV fixture between 44 bytes and 1 MiB.'
}
$audio = [IO.File]::ReadAllBytes($file.FullName)
$ascii = [Text.Encoding]::ASCII
if ($ascii.GetString($audio, 0, 4) -cne 'RIFF' -or $ascii.GetString($audio, 8, 4) -cne 'WAVE') {
    throw 'The fixture must be a RIFF WAV file.'
}
$tag = '"' + (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash + '"'
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
$listener.Start()
Write-Output "Serving WAV at http://127.0.0.1:$Port/tone.wav and /stalled.wav. Press Ctrl+C to stop."
$crlf = [string][char]13 + [char]10

try {
    while ($true) {
        if (!$listener.Pending()) {
            Start-Sleep -Milliseconds 25
            continue
        }
        $client = $listener.AcceptTcpClient()
        try {
            $client.ReceiveTimeout = 3000
            $client.SendTimeout = 3000
            $stream = $client.GetStream()
            $head = [byte[]]::new(8192)
            $length = 0
            while ($length -lt $head.Length) {
                $byte = $stream.ReadByte()
                if ($byte -lt 0) { break }
                $head[$length] = $byte
                $length++
                if ($length -ge 4 -and $head[$length-4] -eq 13 -and $head[$length-3] -eq 10 -and
                        $head[$length-2] -eq 13 -and $head[$length-1] -eq 10) {
                    break
                }
            }
            $lines = $ascii.GetString($head, 0, $length) -split $crlf
            if ($lines[0] -notmatch '^GET /(tone|stalled)\.wav HTTP/1\.[01]$') {
                continue
            }
            $stall = $Matches[1] -eq 'stalled'
            $start = 0
            $status = '200 OK'
            $contentRange = ''
            $range = $lines | Where-Object { $_ -match '^Range:\s*bytes=\d+-$' } | Select-Object -First 1
            if ($range -and $lines -ccontains "if-range: $tag" -and $range -match '^Range:\s*bytes=(\d+)-$') {
                $offset = 0
                if ([int]::TryParse($Matches[1], [ref]$offset) -and $offset -lt $audio.Length) {
                    $start = $offset
                    $status = '206 Partial Content'
                    $contentRange = "Content-Range: bytes $start-$($audio.Length - 1)/$($audio.Length)$crlf"
                    Write-Output "Served range starting at byte $start"
                }
            }

            $header = "HTTP/1.1 $status${crlf}Content-Type: audio/wav${crlf}Content-Length: $($audio.Length - $start)${crlf}Accept-Ranges: bytes${crlf}ETag: $tag${crlf}${contentRange}Connection: close$crlf$crlf"
            $bytes = $ascii.GetBytes($header)
            $stream.Write($bytes, 0, $bytes.Length)
            if ($stall -and $start -eq 0 -and $audio.Length -gt 32768) {
                $stream.Write($audio, 0, 32768)
                $start = 32768
                Start-Sleep -Milliseconds 1500
            }
            $stream.Write($audio, $start, $audio.Length - $start)
        } catch {
            # A probe or canceled seek may close the connection early.
            if ($_.Exception.GetBaseException() -isnot [System.IO.IOException] -and
                $_.Exception.GetBaseException() -isnot [Net.Sockets.SocketException]) { throw }
        } finally {
            $client.Dispose()
        }
    }
} finally {
    $listener.Stop()
}
