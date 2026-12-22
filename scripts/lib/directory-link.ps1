# A link left under target/ leads directory walkers into its target (Issue #8687).
# Delete only the link: never its target, nor a real directory. This runs in
# finally blocks, so a failure is reported without skipping the remaining cleanup.
function Remove-DirectoryLink([string]$Path) {
    try {
        $item = Get-Item -LiteralPath $Path -Force -ErrorAction Ignore
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { [IO.Directory]::Delete($Path) }
    } catch { Write-Error "Cannot remove link ${Path}: $($_.Exception.Message)" -ErrorAction Continue }
}
