/* The HTML demos' one motion definition, mirroring src/ui/sidebar_motion.rs.
 *
 * Classic script (no module), so a `file://` page can load it. Every demo that
 * animates should read the spring from here instead of copying it:
 *
 *   <script src="demo-motion.js"></script>
 *   const { sticky, ms } = ESSRJ_MOTION;
 *   const eased = sticky(t);              // t in 0..1, critically damped
 *   el.style.transitionDuration = ms.move + 'ms';
 *
 * The CSS counterpart is demo-motion.css, which carries the same curve as a
 * `linear()` easing token for transitions.
 */
window.ESSRJ_MOTION = (() => {
  // Must match STICKY_OMEGA in sidebar_motion.rs.
  const OMEGA = 7.0;

  // Mirrors HOVER_MS / PRESS_MS / STATE_MS / MOVE_MS / TRAVEL_MS / POP_MS.
  const ms = { hover: 120, press: 90, state: 200, move: 300, travel: 380, pop: 420 };

  function raw(t){ return 1 - Math.exp(-OMEGA * t) * (1 + OMEGA * t); }
  const end = raw(1);

  /** The iOS spring: critically damped, 0 to 1, no overshoot, long tail. */
  function sticky(t){
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    return raw(t) / end;
  }

  return { ms, sticky };
})();
