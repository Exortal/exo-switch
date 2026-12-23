/* Exa, the Exo Switch mascot. An original character, drawn for this app.
   mood: calm, luna (blocks a Luna model), good, bad, news or busy; exa.css moves her.
   head = true crops to the face, for small sizes. */
/* Shared colors, once per page: a gradient inside a hidden drawing does not paint. */
document.body.insertAdjacentHTML('beforeend', `<svg width="0" height="0" style="position:absolute" aria-hidden="true"><defs>
    <linearGradient id="mHair" x2="0" y2="1"><stop stop-color="#3a2b63"/><stop offset=".5" stop-color="#2a1f4b"/><stop offset="1" stop-color="#8b5cf6"/></linearGradient>
    <linearGradient id="mTail" x2="0" y2="1"><stop stop-color="#2e2252"/><stop offset=".45" stop-color="#4a2f8f"/><stop offset="1" stop-color="#c4a7ff"/></linearGradient>
    <linearGradient id="mFringe" x2="0" y2="1"><stop stop-color="#44336f"/><stop offset="1" stop-color="#2b204d"/></linearGradient>
    <linearGradient id="mEye" x2="0" y2="1"><stop stop-color="#3b1d8f"/><stop offset=".55" stop-color="#8b5cf6"/><stop offset="1" stop-color="#d9c2ff"/></linearGradient>
    <linearGradient id="mCoat" x2="0" y2="1"><stop stop-color="#2b2933"/><stop offset="1" stop-color="#17161c"/></linearGradient>
    <clipPath id="mFace"><path d="M71 104C70 137 97 163 120 165 143 163 170 137 169 104 169 62 71 62 71 104Z"/></clipPath>
  </defs></svg>`);
const exaArt = (mood, size, head) => {
  const eye = (x, f) => `<g transform="translate(${x} 121)${f ? ' scale(-1 1)' : ''}">
    <g class="m-open"><path d="M-13-9C-12-17 9-19 13-9 14 4 11 15 0 16-11 15-14 4-13-9Z" fill="#fff"/>
      <g class="m-iris"${f ? ' transform="scale(-1 1)"' : ''}><g class="m-look"><ellipse cy="1" rx="10" ry="14.500" fill="url(#mEye)"/><ellipse cy="-1" rx="4.600" ry="7" fill="#1a0f38"/>
        <path d="M-7 8q7 7 14 0-2 7-7 7t-7-7Z" fill="#e3d3ff" opacity=".75"/><ellipse cx="-4" cy="-6.500" rx="3.600" ry="4.600" fill="#fff"/><circle cx="4.500" cy="6" r="2" fill="#fff"/>
        <path class="m-star" d="M0-10 2.600-2.600 10 0 2.600 2.600 0 10-2.600 2.600-10 0-2.600-2.600Z" fill="#fff"/></g></g>
      <path d="M-16-7C-11-20 9-21 14-8 7-15-7-15-12-8l-1 5Z" fill="#1d1233"/><path d="M-7 16.500q7 2 13-.500" class="m-thin"/></g>
    <path class="m-shut" d="M-13 3Q0-13 13 3"/><path class="m-doze" d="M-13-1Q0 9 13-1"/></g>`;
  return `<svg class="exa${head ? ' m-crop' : ''}" data-mood="${mood}" viewBox="${head ? '42 20 156 156' : '0 0 240 300'}" width="${size}" height="${head ? size : size * 1.25}" aria-hidden="true">
  <g class="m-all">
    <path class="m-ring" d="M58 53C55 40 84 29 117 24S181 22 182 34"/>
    <g class="m-tailL"><path d="M74 74C38 74 24 108 28 146 31 180 14 200 22 232 28 222 32 220 36 214 34 232 40 244 48 252 48 238 54 230 58 220 72 190 64 160 72 134Z" fill="url(#mTail)" class="m-line"/><path d="M58 98C40 126 50 160 40 196M66 116C54 150 62 176 50 214" class="m-strand"/></g>
    <g class="m-tailR"><path d="M166 74C202 74 216 108 212 146 209 180 226 200 218 232 212 222 208 220 204 214 206 232 200 244 192 252 192 238 186 230 182 220 168 190 176 160 168 134Z" fill="url(#mTail)" class="m-line"/><path d="M182 98C200 126 190 160 200 196M174 116C186 150 178 176 190 214" class="m-strand"/></g>
    <path d="M62 96C60 50 90 38 120 38S180 50 178 96C184 134 172 172 160 186H80C68 172 56 134 62 96Z" fill="url(#mHair)" class="m-line"/>
    <g class="m-cable"><path d="M142 232C176 236 172 268 196 262 208 259 206 250 214 246" fill="none" stroke="#1d1233" stroke-width="7" stroke-linecap="round"/><path d="M142 232C176 236 172 268 196 262 208 259 206 250 214 246" fill="none" stroke="#8b5cf6" stroke-width="3" stroke-linecap="round"/>
      <g transform="translate(217 244) rotate(-32)"><path d="M10-4h7M10 4h7" stroke="#d8d4e4" stroke-width="2.600" stroke-linecap="round"/><rect x="-3" y="-8" width="14" height="16" rx="4" fill="#2b2933" class="m-line"/></g></g>
    <g class="m-legs"><path d="M101 232h15v30h-14ZM124 232h15l-1 30h-14Z" fill="#2a2140" class="m-line"/><path d="M101 243h15M124 243h15" stroke="#8b5cf6" stroke-width="3"/>
      <path d="M100 258h17v18q0 5-5 5H98q-6 0-6-5 0-7 8-9ZM140 258h-17v18q0 5 5 5h14q6 0 6-5 0-7-8-9Z" fill="#f4f1fb" class="m-line"/><path d="M93 277h23M124 277h23" stroke="#8b5cf6" stroke-width="3" stroke-linecap="round"/></g>
    <g class="m-body">
      <path d="M96 166C86 186 82 216 80 238 104 247 136 247 160 238 158 216 154 186 144 166Z" fill="url(#mCoat)" class="m-line"/>
      <path d="M81 229C104 238 136 238 159 229" fill="none" stroke="var(--glow)" stroke-width="3"/>
      <path d="M120 176v63" stroke="#4a4658" stroke-width="2"/>
      <g class="m-chip"><circle cx="103" cy="206" r="7" fill="none" stroke="var(--glow)" stroke-width="2.200"/><path d="M92 210q11 1 22-9" fill="none" stroke="#d9c2ff" stroke-width="2.200" stroke-linecap="round"/></g>
      <path d="M92 172C100 158 140 158 148 172 142 186 130 184 120 180 110 184 98 186 92 172Z" fill="#35323f" class="m-line"/><path d="M110 181v13M130 181v11" stroke="#d9c2ff" stroke-width="2.200" stroke-linecap="round"/>
    </g>
    <g class="m-armL"><path d="M95 176C80 182 70 204 70 220 72 228 86 229 90 222 92 208 98 200 102 192Z" fill="url(#mCoat)" class="m-line"/><path d="M71 215q9 6 19 2" fill="none" stroke="var(--glow)" stroke-width="3"/><circle cx="79.500" cy="228" r="6.500" fill="#ffe6da" class="m-line"/></g>
    <g class="m-armR"><path d="M145 176C160 182 170 204 170 220 168 228 154 229 150 222 148 208 142 200 138 192Z" fill="url(#mCoat)" class="m-line"/><path d="M169 215q-9 6-19 2" fill="none" stroke="var(--glow)" stroke-width="3"/><circle cx="160.500" cy="228" r="6.500" fill="#ffe6da" class="m-line"/></g>
    <g class="m-head">
      <path d="M71 104C70 137 97 163 120 165 143 163 170 137 169 104 169 62 71 62 71 104Z" fill="#fff0e8" class="m-line"/>
      <path clip-path="url(#mFace)" d="M66 60H174V112C166 104 160 108 154 101 146 112 138 98 128 105 118 110 112 97 102 107 92 110 88 100 80 111L66 122Z" fill="#f3c3bd" opacity=".75"/>
      <g class="m-face">
        <g class="m-blush"><ellipse cx="85" cy="140" rx="9" ry="4.500"/><ellipse cx="155" cy="140" rx="9" ry="4.500"/></g>
        ${eye(96)}${eye(144, 1)}
        <path class="m-brow" d="M86 98q9-5 17-2M154 98q-9-5-17-2"/><path class="m-worry" d="M85 101q9-2 16-8M155 101q-9-2-16-8"/>
        <path class="m-stern" d="M85 96q9 0 18 7M155 96q-9 0-18 7"/><path class="m-pout" d="M113 150q7-6 14 0"/><path class="m-smile" d="M112 146q4 5 8 0 4 5 8 0"/><path class="m-grin" d="M110 143q10 3 20 0-1 14-10 14t-10-14Z"/><path class="m-wobble" d="M109 151q4-6 7-1t7 0 8-1"/><ellipse class="m-oh" cx="120" cy="149" rx="4.500" ry="5.500"/>
      </g>
      <path d="M120 40C84 38 62 62 64 104 65 124 68 142 77 158 77 146 80 138 80 128 81 118 84 110 90 100 89 108 91 112 94 115 98 106 104 98 110 88 109 98 112 106 118 113 121 104 127 96 129 86 132 96 138 104 146 109 146 103 146 100 145 95 153 102 159 114 160 128 160 138 163 146 163 158 172 142 175 124 176 104 178 62 156 38 120 40Z" fill="url(#mFringe)" class="m-line"/>
      <path d="M78 82C90 66 106 62 118 62M126 62C142 63 154 70 162 82" fill="none" stroke="#a78bfa" stroke-width="5" stroke-linecap="round" opacity=".55"/>
      <path d="M68 128q1 16 9 30-1-14 3-28ZM172 128q-1 16-9 30 1-14-3-28Z" fill="#8b5cf6" opacity=".8"/>
      <path class="m-ahoge" d="M118 42C108 26 122 14 136 20 126 22 124 32 127 42Z" fill="#44336f"/>
      <path d="M64 100C62 44 178 44 176 100" fill="none" stroke="#17161c" stroke-width="8"/><path d="M64 100C62 44 178 44 176 100" fill="none" stroke="#f4f1fb" stroke-width="4"/>
      <g><rect x="52" y="92" width="20" height="36" rx="10" fill="#f4f1fb" class="m-line"/><rect x="168" y="92" width="20" height="36" rx="10" fill="#f4f1fb" class="m-line"/><rect class="m-led" x="58" y="100" width="7" height="20" rx="3.500"/><rect class="m-led" x="175" y="100" width="7" height="20" rx="3.500"/>
        <path d="M58 92 50 68q12 5 17 22ZM182 92l8-24q-12 5-17 22Z" fill="#2b2933" class="m-line"/><path d="m55 78 6 12M185 78l-6 12" stroke="var(--o)" stroke-width="2.600" stroke-linecap="round"/></g>
      <path d="M62 126C64 148 82 154 100 155" fill="none" stroke="#1d1233" stroke-width="3" stroke-linecap="round"/><circle class="m-led" cx="101" cy="155" r="3.600"/>
      <path class="m-pin" d="m162 62-13 15h8l-5 13 15-17h-8l6-11Z"/>
    </g>
    <g class="m-cross"><path d="M151 212L103 172" stroke="#120b22" stroke-width="25" stroke-linecap="round"/><path d="M151 212L103 172" stroke="#2b2933" stroke-width="20" stroke-linecap="round"/><path d="M96 180q1-9 9-14" stroke="var(--o)" stroke-width="3.500" fill="none"/><circle cx="93" cy="163" r="8.500" fill="#ffe6da" class="m-line"/><path d="M89 212L137 172" stroke="#120b22" stroke-width="25" stroke-linecap="round"/><path d="M89 212L137 172" stroke="#2b2933" stroke-width="20" stroke-linecap="round"/><path d="M144 180q-1-9-9-14" stroke="var(--o)" stroke-width="3.500" fill="none"/><circle cx="147" cy="163" r="8.500" fill="#ffe6da" class="m-line"/></g>
    <path class="m-ring" d="M182 34C184 46 156 57 122 62S61 65 58 53"/><circle class="m-dot" r="5"/>
  </g>
  <g class="m-extra">
    <g class="m-ban"><path class="m-moon" d="M210 92a18 18 0 1 0 14 27 16 16 0 0 1-14-27Z"/><circle cx="208" cy="110" r="27"/><path d="m189 91 38 38"/></g>
    <g class="m-scan"><rect x="78" y="196" width="84" height="46" rx="8"/><path d="M90 209h34M90 219h50M90 229h26"/><path class="m-beam" d="M84 200v38"/></g>
    <g class="m-spark"><path d="m24 70 4 11 11 4-11 4-4 11-4-11-11-4 11-4ZM214 62l3 8 8 3-8 3-3 8-3-8-8-3 8-3ZM30 180l2 6 6 2-6 2-2 6-2-6-6-2 6-2Z"/></g>
    <path class="m-drop" d="M160 82q-12 17 0 23 13-6 0-23Z"/>
    <g class="m-bang"><path d="M216 52l-3 22M211 90v.1"/></g>
  </g></svg>`;
};
