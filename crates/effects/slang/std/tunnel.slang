//! name Tunnel
//! description Rings rushing towards (or away from) a point, shaded by a colour palette: the classic demoscene tunnel.
//! param speed float 0.6 -4 4 "Rings per second"
//! param rings float 4 1 20 "Rings across the canvas"
//! param twist float 0.5 -3 3 "Spiral of the walls"
//! param center point 0 0 "Where it is centred, in canvas units: drag its marker on the canvas"
//! param color color 0.1 0.6 1
//! param background color 0.02 0.0 0.08
float4 effect(Sample s)
{
    float2 p = (s.pos - p_center()) / max(viewSize().y, 1e-3);
    float2 pr = polar(p);
    float depth = 1.0 / max(pr.y, 0.02);
    float bands = tri(depth * 0.25 * p_rings() * 0.5 + time() * p_speed() + pr.x / TAU * p_twist() * 2.0);
    float fade = saturate(pr.y * 3.0);
    return float4(lerp(p_background(), p_color(), bands * fade), 1.0);
}
