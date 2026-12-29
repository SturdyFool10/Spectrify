//! name Heavy fractal
//! description A zooming Julia set warped by layered noise: hundreds of iterations per LED, to stress the compute path.
//! param iterations int 400 8 4000 "Julia iterations per LED"
//! param octaves int 5 1 8 "Noise octaves in the warp"
//! param zoom float 0.35 0.05 2 "How fast it zooms"
//! param speed float 0.25 0 2 "Animation speed"
float4 effect(Sample s)
{
    float t = time() * p_speed();
    // the strip is a line through a 2D plane that slowly rotates and breathes in and out
    float u = s.uv.x * 2.0 - 1.0;
    float a = t * 0.31;
    float2 p = float2(u * cos(a) * 1.6, u * sin(a) * 1.6 + 0.15 * sin(t * 0.7));
    float scale = exp(-abs(sin(t * p_zoom())) * 2.2);
    p = p * scale;

    // warp the point with fbm so the fractal boundary wobbles
    float amp = 0.12;
    float2 w = p;
    for (int o = 0; o < p_octaves(); o++)
    {
        float f = float(1 << o);
        w += amp * float2(vnoise(w * f * 3.0 + float2(t, 0.0)) - 0.5, vnoise(w * f * 3.0 + float2(0.0, -t)) - 0.5);
        amp *= 0.5;
    }

    // Julia set with a moving constant
    float2 c = float2(-0.8 + 0.12 * cos(t * 0.9), 0.156 + 0.1 * sin(t * 0.6));
    float2 z = w * 1.4;
    float iter = 0.0;
    float orbit = 1e9;
    int n = p_iterations();
    for (int i = 0; i < n; i++)
    {
        z = float2(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c;
        orbit = min(orbit, dot(z, z));
        if (dot(z, z) > 256.0) { break; }
        iter += 1.0;
    }
    // smooth escape-time colouring plus an orbit trap glow
    float d = dot(z, z);
    float smooth = iter - log2(max(log2(max(d, 1.0001)), 1e-4)) + 4.0;
    float h = frac(smooth * 0.035 + t * 0.05 + s.uv.x * 0.3);
    float glow = exp(-orbit * 6.0);
    float v = (iter >= float(n) - 0.5) ? (0.05 + glow) : (0.35 + 0.65 * (0.5 + 0.5 * sin(smooth * 0.4)));
    return float4(hsv(h, 0.85 - 0.4 * glow, saturate(v)), 1.0);
}
