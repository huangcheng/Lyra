/** Decorative mark. Its parent supplies the accessible name. */
export function LyraMark({ size = 36 }: { size?: number }) {
  return <img src="/favicon.svg" alt="" width={size} height={size} className="shrink-0" />;
}
