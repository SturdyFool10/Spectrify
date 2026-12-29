//! name Kaleidoscope
//! description Mirrored wedges of drifting colour round the centre.
//! param segments int 6 2 16
//! param speed float 0.12 -1 1
//! param scale float 2 0.5 8
//! param center point 0 0 "Where it is centred, in canvas units: drag its marker on the canvas"
float4 effect(Sample s)
{
    float2 p = (s.pos - p_center()) / max(viewSize().y, 1e-3);
    float2 pr = polar(p);
    float wedge = TAU / float(p_segments());
    FP_PRECISE float a = pr.x + PI - floor((pr.x + PI) / wedge) * wedge;
    a = abs(a - wedge * 0.5);
    float2 q = float2(cos(a), sin(a)) * pr.y * p_scale();
    float t = time() * p_speed();
    float h = fbm(q * 2.0 + float2(t, -t)) * 1.5 + pr.y * 0.5 - t;
    return float4(hsv(h, 0.85, 0.35 + 0.65 * fbm(q * 3.0 - t)), 1.0);
}
