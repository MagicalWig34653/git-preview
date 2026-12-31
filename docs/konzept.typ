// PDF des Konzepts. Quelle ist docs/konzept.md (eine Quelle für Repo und PDF).
// Bauen: typst compile docs/konzept.typ docs/konzept.pdf
#import "@preview/cmarker:0.1.6"
#set document(title: "git-preview: Konzept, Fassung 10", author: "git-preview")
#set page(paper: "a4", margin: (x: 18mm, y: 17mm), footer: context [
  #set text(8pt, fill: luma(110))
  git-preview · Konzept Fassung 10 · Stand 01.01.2027 #h(1fr) #counter(page).display("1 / 1", both: true)
])
#set text(font: ("Helvetica Neue", "Liberation Sans"), size: 9.5pt, lang: "de")
#set par(justify: false, leading: 0.6em, spacing: 0.85em)
#let blau = rgb("#1d4e89")
#let hell = rgb("#e7eef7")
#show heading.where(level: 1): it => block(below: 0.6em, text(19pt, weight: "bold", fill: blau, it.body))
#show heading.where(level: 2): it => block(above: 1.2em, below: 0.55em, text(13.5pt, weight: "bold", fill: blau, it.body))
#show raw.where(block: true): it => block(width: 100%, fill: luma(242), inset: 6pt, radius: 3pt, text(7.9pt, it))
#show raw.where(block: false): set text(8.6pt)
#set table(inset: 4.5pt, stroke: 0.4pt + luma(180), fill: (_, y) => if y == 0 { hell } else { none })
#show table.cell.where(y: 0): set text(weight: "bold")
#cmarker.render(read("konzept.md"))
