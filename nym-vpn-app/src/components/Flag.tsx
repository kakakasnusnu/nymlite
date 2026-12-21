import { useState } from 'react';

// ISO 3166-1 alpha-2 set of flag assets shipped in /public/flags.
const KNOWN = `ad ae af ag ai al am ao aq ar as at au aw ax az ba bb bd be bf bg bh bi bj bm bn bo br bs bt bv bw by bz ca cc cd cf cg ch ci ck cl cm cn co cr cu cv cw cx cy cz de dj dk dm do dz ec ee eg eh er es et eu fi fj fk fm fo fr ga gb gd ge gf gg gh gi gl gm gn gp gq gr gs gt gu gw gy hk hm hn hr ht hu id ie il im in io iq ir is it je jm jo jp ke kg kh ki km kn kp kr kw ky kz la lb lc li lk lr ls lt lu lv ly ma mc md me mg mh mk ml mm mn mo mp mq mr ms mt mu mv mw mx my mz na nc ne nf ng ni nl no np nr nu nz om pa pe pf pg ph pk pl pm pn pr ps pt pw py qa re ro rs ru rw sa sb sc sd se sg sh si sj sk sl sm sn so sr ss st sv sx sy sz tc td tf tg th tj tk tl tm tn to tr tt tv tw tz ua ug um us uy uz va vc ve vg vi vn vu wf ws ye yt za zm zw an ac ta xk`.split(
  ' ',
);

export function hasFlag(code: string): boolean {
  return KNOWN.includes(code.toLowerCase());
}

type Props = {
  code: string;
  alt: string;
  variant?: 'flag' | 'cc-flag';
  className?: string;
};

/** Country flag image from `/flags`, with a plain text fallback. */
export function Flag({ code, alt, variant = 'flag', className }: Props) {
  const [broken, setBroken] = useState(false);
  const lower = (code || '').toLowerCase();

  if (!lower || broken || !hasFlag(lower)) {
    if (variant === 'cc-flag') {
      return (
        <div className={`cc-flag-fallback ${className ?? ''}`}>
          <span className="mono">{lower.toUpperCase() || '?'}</span>
        </div>
      );
    }
    return <span className={`badge unknown ${className ?? ''}`}>?</span>;
  }

  return (
    <img
      src={`/flags/${lower}.svg`}
      alt={alt}
      className={className ?? (variant === 'cc-flag' ? 'cc-flag' : 'flag')}
      draggable={false}
      onError={() => setBroken(true)}
    />
  );
}
