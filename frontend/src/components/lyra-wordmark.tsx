import { LyraMark } from '@/components/lyra-mark';

export function LyraWordmark({ large = false }: { large?: boolean }) {
  return (
    <span
      className="inline-flex items-center gap-[0.28em] font-display font-bold leading-none tracking-[-0.035em] text-foreground select-none"
      style={{ fontSize: large ? 32 : 24 }}
    >
      <LyraMark size={large ? 36 : 28} />
      Lyra
    </span>
  );
}
