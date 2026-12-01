/**
 * Whether a workspace-relative path is a `.env` file: `.env`, or `.env.` followed by a name, such as
 * `.env.local`. These are the only files the Files view lets a person edit, so secrets can be typed in by
 * hand. Mirrors `is_env_file` in `src-tauri/src/git/files.rs`, which is what enforces it.
 */
export function isEnvFile(path: string): boolean {
  if (path.endsWith("/")) return false;
  const name = path.slice(path.lastIndexOf("/") + 1);
  return name === ".env" || (name.startsWith(".env.") && name.length > ".env.".length);
}
