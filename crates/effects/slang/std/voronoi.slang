//! name Voronoi
//! description Cells of colour with glowing edges, each cell drifting through the palette.
//! param scale float 3 0.5 12 "Cells across the canvas height"
//! param speed float 0.1 -1 1 "Colour drift"
//! param edge float 0.6 0 1 "Brightness of the cell edges"
//! param saturation float 0.8 0 1
float4 effect(Sample s)
{
    float2 p = s.uv * float2(aspect(), 1.0) * p_scale();
    float d = worley(p);
    int2 cell = int2(floor(p));
    float h = hashCell(cell.x, cell.y, 5) + time() * p_speed();
    float edge = 1.0 - smoothstep(0.0, 0.25, d);
    float3 c = hsv(h, p_saturation(), 0.45 + 0.55 * (1.0 - d));
    return float4(saturate(c + edge * p_edge() * 0.5), 1.0);
}
