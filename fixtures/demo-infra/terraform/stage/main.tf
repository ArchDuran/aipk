terraform {
  backend "s3" {
    bucket = "acme-terraform-state"
    key    = "stage/terraform.tfstate"
    region = "eu-central-1"
  }
}

module "cluster" {
  source              = "../modules/cluster"
  name                = "stage-eu-1"
  node_count          = 4
  night_scale_to_zero = true   # ночью нод мало — это нормально
}
