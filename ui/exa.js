/* Exa, the Exo Switch mascot. The pictures are in ui/exa/, one per mood.
   mood: calm, luna, good, bad, news or busy; exa.css moves her.
   head = true crops to the face, for small sizes. */
const EXA_PICS = { calm: 'calm', luna: 'luna', good: 'good', bad: 'bad', news: 'news', busy: 'busy', yes: 'good', no: 'bad', hmm: 'busy' };
/* Where her face is in each picture: left, top and size. */
const EXA_FACE = { calm: [70, 74, 170], luna: [76, 52, 170], good: [74, 50, 170], bad: [74, 58, 170], news: [74, 52, 170], busy: [74, 52, 170] };
const exaSrc = (mood) => `/_ui/exa/${EXA_PICS[mood] || 'calm'}.webp`;
const mascotHidden = () => document.documentElement.classList.contains("no-mascot");
const exaArt = (mood, size, head) => {
  if (mascotHidden()) return "";
  const pic = EXA_PICS[mood] || 'calm', box = head ? EXA_FACE[pic] : null;
  const beam = pic === 'busy' && !head ? '<path class="m-beam" d="M118 245v46"/>' : '';
  return `<svg class="exa${head ? ' m-crop' : ''}" data-mood="${pic}" viewBox="${head ? `${box[0]} ${box[1]} ${box[2]} ${box[2]}` : '22 30 278 310'}" width="${head ? size : Math.round(size * 1.12)}" height="${head ? size : Math.round(size * 1.25)}" aria-hidden="true"><g class="m-all"><image href="${exaSrc(mood)}" width="322" height="344"/>${beam}</g></svg>`;
};
