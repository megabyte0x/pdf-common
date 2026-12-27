const [engine, output] = process.argv.slice(1);
async function create() {
  const lib = require(engine);
  const useLib = engine === "pdf-lib";
  const pdf = useLib ? await lib.PDFDocument.create() :
    new lib.jsPDF({unit:"pt", format:[595,842], compress:true});
  const font = useLib ? await pdf.embedFont(lib.StandardFonts.Helvetica) : null;
  if (!useLib) pdf.setFontSize(11);
  for (let i = 1; i <= 20; i++) {
    const page = useLib ? pdf.addPage([595,842]) : (i === 1 ? pdf : pdf.addPage());
    for (let j = 0; j < 45; j++) {
      const text = `Page ${i} line ${j}: offline PDF tools keep every byte on the device.`;
      const y = 760 - 15*j;
      if (useLib) page.drawText(text, {x:72, y, size:11, font});
      else page.text(text, 72, 842-y);
    }
  }
  return useLib ? await pdf.save() : Buffer.from(pdf.output("arraybuffer"));
}
async function measure() {
  await create();
  const times = [];
  let bytes;
  for (let sample = 0; sample < 9; sample++) {
    const start = performance.now();
    bytes = await create();
    times.push((performance.now() - start) / 1000);
  }
  require("fs").writeFileSync(output, bytes);
  console.log(times.sort((a,b) => a-b)[4]);
}
measure().catch(error => { console.error(error); process.exitCode = 1; });
