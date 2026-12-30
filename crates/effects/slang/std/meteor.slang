//! name Meteor
//! description A bright head racing across the canvas, leaving a trail that fades on its own. The trail is per-LED memory, so it follows the head anywhere on the canvas.
//! state
//! param color color 0.6 0.9 1
//! param background color 0 0 0.02
//! param speed float 0.35 -3 3 "Passes per second"
//! param width float 0.04 0.005 0.5 "Head size (fraction of the canvas)"
//! param decay float 2.5 0.2 12 "How fast the trail fades (per second)"
//! param angle float 0 0 360
float4 effect(Sample s, inout float4 state)
{
    float head = frac(time() * p_speed());
    // The head is drawn as the stretch it covered since the last frame, not as the one spot it is at: where frames are far apart (a slow
    // moment, a fast meteor) it would otherwise hop from place to place and leave a trail of gaps.
    float moved = clamp(p_speed() * deltaTime(), -0.25, 0.25);
    float start = head - max(moved, 0.0);
    float reach = abs(moved);
    // how far ahead of the start of that stretch this LED is, round the canvas
    float ahead = frac(along(s, p_angle()) - start);
    float d = ahead <= reach ? 0.0 : min(ahead - reach, 1.0 - ahead);
    float lit = saturate(1.0 - d / p_width());
    state.x = max(state.x * exp(-p_decay() * deltaTime()), lit);
    return float4(lerp(p_background(), p_color(), state.x), 1.0);
}
