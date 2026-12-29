//! name Aurora
//! description Slow green and violet curtains drifting across the canvas.
//! param speed float 0.12 0 1
//! param scale float 1.2 0.2 6 "Curtain size"
//! param color1 color 0.1 1.0 0.5
//! param color2 color 0.6 0.2 1.0
//! param brightness float 1 0 1
float4 effect(Sample s)
{
    float2 p = s.uv * float2(aspect(), 1.0) * p_scale() * 3.0;
    float t = time() * p_speed();
    float curtain = gnoise(float2(p.x * 0.9 + t, t * 0.7)) * 0.5 + 0.5;
    float band = pulse(p.y * 0.35, curtain * 0.9 + 0.1, 0.45);
    float hue = gnoise(float2(p.x * 0.5 - t * 0.6, p.y * 0.3 + 3.0)) * 0.5 + 0.5;
    float3 c = lerp(p_color1(), p_color2(), saturate(hue * 1.3));
    return float4(c * band * p_brightness(), 1.0);
}
